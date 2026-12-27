use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use crate::keymap::{BindableAction, UNSUPPORTED_KEY_MODIFIERS};
use crate::search::SearchDirection;

use super::editing::is_paste_key;
use super::transcript_ops::TranscriptScroll;
use super::types::{ActiveModal, App, AppAction, FocusedPane, SidebarView};

impl App {
    pub(super) fn is_subagent_inspector_allowed_action(action: BindableAction) -> bool {
        matches!(
            action,
            BindableAction::EnterManageMode
                | BindableAction::ToggleZoom
                | BindableAction::ToggleWorktrees
                | BindableAction::ToggleTrace
                | BindableAction::ToggleTower
                | BindableAction::ScrollUp
                | BindableAction::ScrollDown
                | BindableAction::FocusNextPane
                | BindableAction::FocusPrevPane
                | BindableAction::FocusPaneLeft
                | BindableAction::FocusPaneRight
                | BindableAction::FocusPaneUp
                | BindableAction::FocusPaneDown
                | BindableAction::ResizePaneLeft
                | BindableAction::ResizePaneRight
                | BindableAction::ResizePaneUp
                | BindableAction::ResizePaneDown
                | BindableAction::ResetPaneSizes
                | BindableAction::CommandPalette
                | BindableAction::QuickSwitch
                | BindableAction::Help
                | BindableAction::Quit
        )
    }

    pub fn handle_key_event(&mut self, key: KeyEvent) -> bool {
        if key.kind == KeyEventKind::Release {
            return false;
        }
        if is_paste_key(key) && key.modifiers.contains(KeyModifiers::SUPER) {
            self.sync_focus_in();
            let in_color_input = self.top_modal() == Some(ActiveModal::Settings)
                && self.modals.settings().is_some_and(|p| {
                    p.active_tab == crate::theme::SettingsModalTab::Colors
                        && p.color_input.is_some()
                });
            let in_palette = self.top_modal() == Some(ActiveModal::Palette);
            let in_session_picker = self.top_modal() == Some(ActiveModal::SessionPicker);
            let in_quick_switcher = self.top_modal() == Some(ActiveModal::QuickSwitcher);
            let in_help_filter = self.top_modal() == Some(ActiveModal::Help)
                && self.modals.help().is_some_and(|h| h.filter_active);
            let in_side_question = self.top_modal() == Some(ActiveModal::SideQuestion);
            let in_race_launch = self.top_modal() == Some(ActiveModal::RaceLaunch);
            let in_search = !self.has_active_modal() && self.interaction.transcript_search.editing;
            let in_rename = !self.has_active_modal()
                && self.interaction.focused_pane == FocusedPane::Tree
                && self.interaction.rename_prompt.is_some();
            let in_wt_filter = !self.has_active_modal()
                && self.interaction.focused_pane == FocusedPane::Tree
                && self.worktree_panel.sidebar_view == SidebarView::Worktrees
                && self.worktree_panel.worktree_filter_active;
            let in_terminal = !self.has_active_modal()
                && !self.active_is_group()
                && !self.is_focused_subagent_inspector_active()
                && !self.is_focused_trace_inspector_active()
                && !self.is_focused_control_tower_active()
                && !self.is_focused_race_scorecard_active()
                && !self.is_focused_snapshots_active()
                && !self.interaction.transcript_search.editing
                && self.interaction.focused_pane == FocusedPane::Terminal
                && !self.is_terminal_exited(&self.thread_store.active_thread_id);
            let in_composer = !self.has_active_modal()
                && !self.active_is_group()
                && !self.is_focused_subagent_inspector_active()
                && !self.is_focused_trace_inspector_active()
                && !self.is_focused_control_tower_active()
                && !self.is_focused_race_scorecard_active()
                && !self.is_focused_snapshots_active()
                && !self.interaction.transcript_search.editing
                && self.interaction.focused_pane == FocusedPane::Composer;
            if in_color_input
                || in_palette
                || in_session_picker
                || in_quick_switcher
                || in_help_filter
                || in_side_question
                || in_race_launch
                || in_search
                || in_rename
                || in_wt_filter
                || in_terminal
                || in_composer
            {
                self.paste_from_clipboard();
                self.sync_focus_out();
                return true;
            }
            return false;
        }
        let is_super_c = matches!(key.code, KeyCode::Char('c' | 'C'))
            && key.modifiers.contains(KeyModifiers::SUPER)
            && !key.modifiers.intersects(
                KeyModifiers::CONTROL
                    | KeyModifiers::ALT
                    | KeyModifiers::HYPER
                    | KeyModifiers::META,
            );
        if is_super_c {
            if self.top_modal() == Some(ActiveModal::SideQuestion) {
                self.sync_focus_in();
                self.interaction.pending_g_prefix = false;
                self.copy_side_question_selection_or_answer();
                self.sync_focus_out();
                return true;
            }
            if !self.has_active_modal() && self.has_copyable_selection() {
                self.sync_focus_in();
                self.interaction.pending_g_prefix = false;
                self.copy_active_selection();
                self.sync_focus_out();
                return true;
            }
        }
        if key.modifiers.intersects(UNSUPPORTED_KEY_MODIFIERS) {
            return false;
        }
        self.sync_focus_in();
        if self.active_is_group()
            && matches!(
                self.interaction.focused_pane,
                FocusedPane::Composer | FocusedPane::Terminal
            )
        {
            self.interaction.focused_pane = FocusedPane::Tree;
            self.ui_prefs.sidebar_hidden = false;
            self.sync_focus_out();
        }

        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        let no_ctrl_alt = !ctrl && !alt;

        // 1. Modal priority first (before EnterManageMode & ToggleZoom)
        if self.handle_key_modals(key) {
            return true;
        }

        if self.is_control_tower_visible() {
            self.interaction.pending_g_prefix = false;
            if let Some(action) = self.ui_prefs.keymap.match_write_key(key) {
                if matches!(
                    action,
                    BindableAction::ToggleTower
                        | BindableAction::ToggleTrace
                        | BindableAction::CommandPalette
                        | BindableAction::QuickSwitch
                        | BindableAction::Help
                        | BindableAction::Quit
                ) {
                    self.execute_bindable_action(action);
                    self.sync_focus_out();
                    return true;
                }
                if action == BindableAction::ToggleWorktrees {
                    self.exit_control_tower();
                    self.execute_bindable_action(action);
                    self.sync_focus_out();
                    return true;
                }
            }
            let _ = self.handle_key_control_tower(key);
            self.sync_focus_out();
            return true;
        }

        if ctrl && !alt && shift && matches!(key.code, KeyCode::Char('c' | 'C')) {
            if self.has_copyable_selection() {
                self.interaction.pending_g_prefix = false;
                self.copy_active_selection();
            }
            self.sync_focus_out();
            return true;
        }

        let live_terminal_focused = self.interaction.focused_pane == FocusedPane::Terminal
            && !self.active_is_group()
            && !self.is_terminal_exited(&self.thread_store.active_thread_id);
        if ctrl
            && !alt
            && !shift
            && matches!(key.code, KeyCode::Char('c' | 'C'))
            && !live_terminal_focused
            && self.has_focused_copyable_selection()
        {
            self.interaction.pending_g_prefix = false;
            self.copy_active_selection();
            self.sync_focus_out();
            return true;
        }

        // 2. WRITE Mode (Terminal & Composer unified minimal intercepts)
        if matches!(
            self.interaction.focused_pane,
            FocusedPane::Terminal | FocusedPane::Composer
        ) {
            self.interaction.pending_g_prefix = false;
            if let Some(feature) = self.active_focused_stage_feature() {
                return self.dispatch_focused_stage_feature_key(feature, key);
            }
            if self.is_focused_subagent_inspector_active() {
                if let Some(action) = self.ui_prefs.keymap.match_write_key(key) {
                    if Self::is_subagent_inspector_allowed_action(action) {
                        self.execute_bindable_action(action);
                        self.sync_focus_out();
                        return true;
                    }
                }
                return self.handle_key_subagent_inspector(key);
            }
            if let Some(action) = self.ui_prefs.keymap.match_write_key(key) {
                let pty_passthrough = (self.interaction.focused_pane == FocusedPane::Terminal
                    && matches!(action, BindableAction::ToggleCards | BindableAction::Steer))
                    || (self.interaction.focused_pane == FocusedPane::Composer
                        && action == BindableAction::Steer
                        && key.code == KeyCode::Enter
                        && !(self.active_thread_is_busy_or_permission()
                            || self
                                .thread_store
                                .thread_queue_paused
                                .contains(&self.thread_store.active_thread_id)))
                    || (self.active_pty_is_alt_screen()
                        && matches!(
                            action,
                            BindableAction::ScrollUp
                                | BindableAction::ScrollDown
                                | BindableAction::PrevSibling
                                | BindableAction::NextSibling
                                | BindableAction::TreeUp
                                | BindableAction::TreeDown
                                | BindableAction::TreeParent
                                | BindableAction::TreeChild
                        ));
                if !pty_passthrough {
                    self.execute_bindable_action(action);
                    self.sync_focus_out();
                    return true;
                }
            }

            if self.interaction.focused_pane == FocusedPane::Terminal {
                if self.is_terminal_exited(&self.thread_store.active_thread_id) {
                    let tid = self.thread_store.active_thread_id.clone();
                    if key.code == KeyCode::Esc && no_ctrl_alt {
                        if self.interaction.pane_selection.is_some() {
                            self.clear_pane_selection();
                            self.sync_focus_out();
                            return true;
                        }
                        self.focus_tree();
                        return true;
                    }
                    if key.code == KeyCode::Enter && no_ctrl_alt && !shift {
                        let (rows, cols) = self.current_terminal_dims_or_default();
                        self.pending_actions.push_back(AppAction::PtyRestart {
                            thread_id: tid,
                            rows,
                            cols,
                        });
                        self.sync_focus_out();
                        return true;
                    }
                    let scroll_delta: Option<isize> = if no_ctrl_alt {
                        match key.code {
                            KeyCode::Up | KeyCode::Char('k') if !shift => Some(1),
                            KeyCode::Down | KeyCode::Char('j') if !shift => Some(-1),
                            KeyCode::PageUp => Some(self.terminal_scroll_page_lines()),
                            KeyCode::PageDown => Some(-self.terminal_scroll_page_lines()),
                            KeyCode::Home | KeyCode::Char('g') if !shift => Some(1_000_000),
                            KeyCode::End | KeyCode::Char('G') => Some(-1_000_000),
                            _ => None,
                        }
                    } else if ctrl && !alt && !shift {
                        match key.code {
                            KeyCode::Char('u' | 'U') => Some(self.terminal_scroll_page_lines()),
                            KeyCode::Char('d' | 'D') => Some(-self.terminal_scroll_page_lines()),
                            _ => None,
                        }
                    } else {
                        None
                    };
                    if let Some(delta) = scroll_delta {
                        self.pending_actions.push_back(AppAction::PtyScroll {
                            thread_id: tid,
                            delta,
                        });
                        self.sync_focus_out();
                        return true;
                    }
                    self.sync_focus_out();
                    return true;
                }
                if key.code == KeyCode::Esc
                    && no_ctrl_alt
                    && !shift
                    && self.interaction.pane_selection.is_some()
                {
                    self.clear_pane_selection();
                    self.sync_focus_out();
                    return true;
                }
                let app_cursor = self
                    .thread_store
                    .pty_screens
                    .get(&self.thread_store.active_thread_id)
                    .is_some_and(|s| s.application_cursor);
                if let Some(bytes) = crate::vt_input::encode_key_event(key, app_cursor) {
                    if !bytes.is_empty() {
                        self.pending_actions.push_back(AppAction::PtyWrite {
                            thread_id: self.thread_store.active_thread_id.clone(),
                            bytes,
                        });
                    }
                    self.sync_focus_out();
                    return true;
                }
                self.sync_focus_out();
                return false;
            }

            // FocusedPane::Composer
            if self.worktree_panel.worktree_autocomplete_open
                && self.handle_key_worktree_autocomplete(key)
            {
                self.sync_focus_out();
                return true;
            }
            if ctrl && !alt && !shift && matches!(key.code, KeyCode::Char('c' | 'C')) {
                if self.active_thread_is_busy() {
                    self.initiate_active_turn_cancel();
                } else if !self.composer.input_buffer.is_empty()
                    || !self.composer.pending_attachments.is_empty()
                {
                    let had_text = !self.composer.input_buffer.is_empty();
                    let cleared_edit = self.composer.editing_queued.take();
                    self.composer.input_buffer.clear();
                    self.composer.pending_attachments.clear();
                    self.composer.cursor_position = 0;
                    if let Some(edit) = cleared_edit {
                        self.restore_stashed_thread_draft(&edit.thread_id);
                    }
                    self.composer.composer_history.reset_navigation();
                    self.composer.composer_desired_col = None;
                    self.worktree_panel.worktree_autocomplete_open = false;
                    self.worktree_panel.worktree_autocomplete_idx = 0;
                    self.composer.composer_completion = None;
                    self.composer.composer_completion_dismissed = false;
                    self.composer.slash_popup_idx = 0;
                    self.composer.slash_popup_dismissed = false;
                    self.interaction.status_notice = Some(if had_text {
                        "Cleared input".to_string()
                    } else {
                        "Cleared attachments".to_string()
                    });
                    self.promote_eligible_deferred_permissions();
                } else {
                    self.interaction.status_notice = Some("Use /:quit (or :q) to exit".to_string());
                }
                self.sync_focus_out();
                return true;
            }
            if no_ctrl_alt && key.code == KeyCode::Esc {
                if self.worktree_panel.worktree_autocomplete_open {
                    self.worktree_panel.worktree_autocomplete_open = false;
                } else if self.has_visible_slash_popup() {
                    self.composer.slash_popup_dismissed = true;
                    self.composer.composer_completion = None;
                    self.composer.composer_completion_dismissed = true;
                } else if self
                    .composer
                    .composer_completion
                    .as_ref()
                    .and_then(|c| c.active())
                    .is_some()
                {
                    self.composer.composer_completion = None;
                    self.composer.composer_completion_dismissed = true;
                } else if let Some(edit) = self.composer.editing_queued.take() {
                    self.composer.input_buffer.clear();
                    self.composer.pending_attachments.clear();
                    self.composer.cursor_position = 0;
                    self.composer.composer_scroll_y = 0;
                    self.composer.composer_desired_col = None;
                    self.composer.composer_history.reset_navigation();
                    self.restore_stashed_thread_draft(&edit.thread_id);
                    self.set_typed_notice(
                        super::render_cache::StatusNoticeKind::Info,
                        "Cancelled queued edit",
                        None,
                    );
                    self.promote_eligible_deferred_permissions();
                } else if self.active_thread_is_busy() {
                    self.initiate_active_turn_cancel();
                } else {
                    self.clear_pane_selection();
                }
                self.sync_focus_out();
                return true;
            }
            if !self.has_active_modal()
                && self.has_visible_slash_popup()
                && self.handle_key_slash_popup(key)
            {
                self.sync_focus_out();
                return true;
            }
            if !self.has_active_modal()
                && self
                    .composer
                    .composer_completion
                    .as_ref()
                    .and_then(|c| c.active())
                    .is_some()
            {
                if no_ctrl_alt
                    && !shift
                    && key.code == KeyCode::Right
                    && self.composer.cursor_position == self.composer.input_buffer.len()
                {
                    self.accept_composer_completion();
                    self.sync_focus_out();
                    return true;
                }
                if let Some(action) = self.ui_prefs.keymap.match_composer_completion_key(key) {
                    match action {
                        BindableAction::AcceptCompletion => {
                            self.accept_composer_completion();
                            self.sync_focus_out();
                            return true;
                        }
                        BindableAction::NextCompletion => {
                            if let Some(ref mut ac) = self.composer.composer_completion {
                                ac.step_next();
                            }
                            self.sync_focus_out();
                            return true;
                        }
                        BindableAction::PrevCompletion => {
                            if let Some(ref mut ac) = self.composer.composer_completion {
                                ac.step_prev();
                            }
                            self.sync_focus_out();
                            return true;
                        }
                        BindableAction::DismissCompletion => {
                            self.composer.composer_completion = None;
                            self.composer.composer_completion_dismissed = true;
                            self.sync_focus_out();
                            return true;
                        }
                        _ => {}
                    }
                }
            }
            if no_ctrl_alt
                && !self.has_visible_completion()
                && (key.code == KeyCode::BackTab || (key.code == KeyCode::Tab && shift))
            {
                self.cycle_active_thread_mode();
                self.sync_focus_out();
                return true;
            }
            let handled = self.handle_key_composer(key);
            self.sync_focus_out();
            return handled;
        }

        let had_g_prefix = std::mem::take(&mut self.interaction.pending_g_prefix);

        // 3. MANAGE Mode (FocusedPane::Tree)
        if self.interaction.focused_pane == FocusedPane::Tree {
            if self.interaction.rename_prompt.is_some() {
                self.ui_prefs.sidebar_unhidden_by_manage = false;
                self.handle_key_rename_prompt(key);
                self.sync_focus_out();
                return true;
            }
            if self.worktree_panel.sidebar_view == SidebarView::Worktrees
                && self.worktree_panel.worktree_filter_active
            {
                self.ui_prefs.sidebar_unhidden_by_manage = false;
                self.handle_key_worktree_filter(key);
                self.sync_focus_out();
                return true;
            }
            if self.interaction.transcript_search.editing {
                self.ui_prefs.sidebar_unhidden_by_manage = false;
                self.handle_key_transcript_search(key);
                return true;
            }

            // Tab switches between Grein and Worktrees sidebar views
            if no_ctrl_alt && key.code == KeyCode::Tab {
                self.ui_prefs.sidebar_unhidden_by_manage = false;
                self.toggle_worktrees_sidebar_view();
                return true;
            }

            // Help via ?
            if no_ctrl_alt && key.code == KeyCode::Char('?') {
                self.ui_prefs.sidebar_unhidden_by_manage = false;
                self.open_help_modal();
                self.sync_focus_out();
                return true;
            }

            // Sidebar Command Palette (:, or p in Worktrees) and Pin/Unpin (p in Grein)
            if no_ctrl_alt && key.code == KeyCode::Char(':') {
                self.ui_prefs.sidebar_unhidden_by_manage = false;
                self.open_command_palette("");
                self.sync_focus_out();
                return true;
            }
            if no_ctrl_alt && !shift && key.code == KeyCode::Char('o') {
                self.ui_prefs.sidebar_unhidden_by_manage = false;
                self.open_quick_switcher();
                self.sync_focus_out();
                return true;
            }
            if no_ctrl_alt && !shift && key.code == KeyCode::Char('m') {
                self.ui_prefs.sidebar_unhidden_by_manage = false;
                self.set_mouse_capture_enabled(!self.ui_prefs.mouse_capture);
                self.sync_focus_out();
                return true;
            }
            if no_ctrl_alt && !shift && key.code == KeyCode::Char('p') {
                self.ui_prefs.sidebar_unhidden_by_manage = false;
                if self.worktree_panel.sidebar_view == SidebarView::Worktrees {
                    self.open_command_palette("");
                } else {
                    let prev_split = (self.split.layout, self.split.pinned.clone());
                    self.handle_manage_pin_key();
                    if (self.split.layout, self.split.pinned.clone()) != prev_split {
                        self.clear_pane_selection();
                    }
                }
                self.sync_focus_out();
                return true;
            }
            if self.worktree_panel.sidebar_view == SidebarView::Grein
                && no_ctrl_alt
                && !shift
                && key.code == KeyCode::Char('w')
            {
                self.ui_prefs.sidebar_unhidden_by_manage = false;
                self.handle_manage_cycle_split_pane();
                self.sync_focus_out();
                return true;
            }
            if self.worktree_panel.sidebar_view == SidebarView::Grein
                && no_ctrl_alt
                && !shift
                && key.code == KeyCode::Char('t')
            {
                self.ui_prefs.sidebar_unhidden_by_manage = false;
                self.toggle_trace_inspector();
                self.sync_focus_out();
                return true;
            }
            if self.worktree_panel.sidebar_view == SidebarView::Grein
                && no_ctrl_alt
                && !shift
                && key.code == KeyCode::Char('c')
            {
                self.ui_prefs.sidebar_unhidden_by_manage = false;
                self.toggle_control_tower();
                self.sync_focus_out();
                return true;
            }

            // Quit (with confirm if busy agents or live PTYs)
            if ctrl && !alt && matches!(key.code, KeyCode::Char('c' | 'C')) {
                self.ui_prefs.sidebar_unhidden_by_manage = false;
                self.request_quit_with_confirm();
                self.sync_focus_out();
                return true;
            }

            // Plain 1..9 jumps directly to depth-0 root 1..9 and enters WRITE
            if no_ctrl_alt && !shift {
                if let KeyCode::Char(c @ '1'..='9') = key.code {
                    self.ui_prefs.sidebar_unhidden_by_manage = false;
                    self.select_root_by_index((c as u8 - b'0') as usize);
                    self.sync_focus_out();
                    return true;
                }
            }

            // Check keymap bindings in MANAGE too (Ctrl+G exits MANAGE -> WRITE;
            // Ctrl+Shift+P opens Command Palette; user-bound shortcuts also fire)
            if let Some(action) = self.ui_prefs.keymap.match_write_key(key) {
                let is_grein_tree_step = matches!(
                    action,
                    BindableAction::TreeUp
                        | BindableAction::TreeDown
                        | BindableAction::TreeParent
                        | BindableAction::TreeChild
                );
                if !(self.worktree_panel.sidebar_view == SidebarView::Worktrees
                    && is_grein_tree_step)
                {
                    self.ui_prefs.sidebar_unhidden_by_manage = false;
                    self.execute_bindable_action(action);
                    self.sync_focus_out();
                    return true;
                }
            }

            // Right-pane preview scrolling (Ctrl+U/D & PageUp/PageDown half-page, Ctrl+B/F full-page)
            match (key.code, ctrl, alt, shift) {
                (KeyCode::Char('u' | 'U'), true, false, _)
                | (KeyCode::PageUp, false, false, false) => {
                    self.ui_prefs.sidebar_unhidden_by_manage = false;
                    let step = self.half_page_scroll_lines();
                    self.scroll_manage_preview(false, step);
                    self.sync_focus_out();
                    return true;
                }
                (KeyCode::Char('d' | 'D'), true, false, _)
                | (KeyCode::PageDown, false, false, false) => {
                    self.ui_prefs.sidebar_unhidden_by_manage = false;
                    let step = self.half_page_scroll_lines();
                    self.scroll_manage_preview(true, step);
                    self.sync_focus_out();
                    return true;
                }
                (KeyCode::Char('b' | 'B'), true, false, _) => {
                    self.ui_prefs.sidebar_unhidden_by_manage = false;
                    let step = self.full_page_scroll_lines();
                    self.scroll_manage_preview(false, step);
                    self.sync_focus_out();
                    return true;
                }
                (KeyCode::Char('f' | 'F'), true, false, _) => {
                    self.ui_prefs.sidebar_unhidden_by_manage = false;
                    let step = self.full_page_scroll_lines();
                    self.scroll_manage_preview(true, step);
                    self.sync_focus_out();
                    return true;
                }
                _ => {}
            }

            // Symmetric zoom toggle in MANAGE (both Grein and Worktrees)
            if !alt && matches!(key.code, KeyCode::Char('z' | 'Z')) {
                self.toggle_manage_zoom_from_z();
                self.sync_focus_out();
                return true;
            }

            self.ui_prefs.sidebar_unhidden_by_manage = false;

            // View-specific MANAGE controls
            if self.worktree_panel.sidebar_view == SidebarView::Worktrees {
                if no_ctrl_alt && key.code == KeyCode::Char('/') {
                    self.worktree_panel.worktree_filter_active = true;
                    self.worktree_panel.worktree_filter_cursor =
                        self.worktree_panel.worktree_filter_query.len();
                    self.sync_focus_out();
                    return true;
                }
                if no_ctrl_alt && key.code == KeyCode::Esc {
                    if self.interaction.pane_selection.is_some() {
                        self.clear_pane_selection();
                    } else if !self.worktree_panel.worktree_filter_query.is_empty() {
                        self.worktree_panel.worktree_filter_query.clear();
                        self.worktree_panel.worktree_filter_cursor = 0;
                        self.clamp_worktree_selection();
                        self.maybe_fetch_selected_worktree_diff(false);
                    } else if self.ui_prefs.sidebar_hidden {
                        self.focus_tree();
                    } else {
                        self.toggle_composer_tree_focus();
                    }
                    self.sync_focus_out();
                    return true;
                }
                self.handle_key_worktrees_tree(key, had_g_prefix);
                self.sync_focus_out();
                return true;
            }

            // Grein view: filter/search & Esc & sibling stepping & Grein actions
            if no_ctrl_alt {
                match key.code {
                    KeyCode::Char('/') => {
                        self.open_transcript_search(SearchDirection::Forward);
                        self.sync_focus_out();
                        return true;
                    }
                    KeyCode::Char('n') if !self.interaction.transcript_search.query.is_empty() => {
                        self.step_transcript_search(true);
                        self.sync_focus_out();
                        return true;
                    }
                    KeyCode::Char('N') if !self.interaction.transcript_search.query.is_empty() => {
                        self.step_transcript_search(false);
                        self.sync_focus_out();
                        return true;
                    }
                    KeyCode::Esc => {
                        if self.interaction.pane_selection.is_some() {
                            self.clear_pane_selection();
                        } else if !self.interaction.transcript_search.query.is_empty() {
                            self.interaction.transcript_search.clear();
                        } else if self.interaction.control_tower.is_some() {
                            self.exit_control_tower();
                        } else if self.interaction.race_scorecard.is_some() {
                            self.exit_race_scorecard();
                        } else if self.interaction.snapshots_timeline.is_some() {
                            self.exit_snapshots_timeline();
                        } else if self.interaction.trace_inspector.is_some() {
                            self.exit_trace_inspector();
                        } else if self.interaction.inspected_subagent.is_some() {
                            self.exit_subagent_inspector();
                        } else if self.ui_prefs.sidebar_hidden {
                            self.focus_tree();
                        } else {
                            let _ = self.activate_selected_tree_node();
                        }
                        self.sync_focus_out();
                        return true;
                    }
                    _ => {}
                }
            }
            if (ctrl && !alt && !shift && matches!(key.code, KeyCode::Char('p' | 'P')))
                || (no_ctrl_alt && !shift && key.code == KeyCode::Char('['))
            {
                self.step_sibling_at_current_depth(false);
                self.sync_focus_out();
                return true;
            }
            if (ctrl && !alt && matches!(key.code, KeyCode::Char('n' | 'N')))
                || (no_ctrl_alt && !shift && key.code == KeyCode::Char(']'))
            {
                self.step_sibling_at_current_depth(true);
                self.sync_focus_out();
                return true;
            }
            let _ = self.handle_key_tree_with_prefix(key, had_g_prefix);
            self.sync_focus_out();
            return true;
        }

        // 4. Legacy Transcript pane fallback (if unit tests explicitly focus Transcript)
        if self.interaction.transcript_search.editing {
            self.handle_key_transcript_search(key);
            return true;
        }
        if self.is_focused_control_tower_active() {
            if let Some(action) = self.ui_prefs.keymap.match_write_key(key) {
                if Self::is_subagent_inspector_allowed_action(action) {
                    self.execute_bindable_action(action);
                    self.sync_focus_out();
                    return true;
                }
            }
            return self.handle_key_control_tower(key);
        }
        if self.is_focused_race_scorecard_active() {
            if let Some(action) = self.ui_prefs.keymap.match_write_key(key) {
                if Self::is_subagent_inspector_allowed_action(action) {
                    self.execute_bindable_action(action);
                    self.sync_focus_out();
                    return true;
                }
            }
            return self.handle_key_race_scorecard(key);
        }
        if self.is_focused_snapshots_active() {
            if let Some(action) = self.ui_prefs.keymap.match_write_key(key) {
                if Self::is_subagent_inspector_allowed_action(action) {
                    self.execute_bindable_action(action);
                    self.sync_focus_out();
                    return true;
                }
            }
            return self.handle_key_snapshots_timeline(key);
        }
        if self.is_focused_trace_inspector_active() {
            if let Some(action) = self.ui_prefs.keymap.match_write_key(key) {
                if Self::is_subagent_inspector_allowed_action(action) {
                    self.execute_bindable_action(action);
                    self.sync_focus_out();
                    return true;
                }
            }
            return self.handle_key_trace_inspector(key);
        }
        if self.is_focused_subagent_inspector_active() {
            if let Some(action) = self.ui_prefs.keymap.match_write_key(key) {
                if Self::is_subagent_inspector_allowed_action(action) {
                    self.execute_bindable_action(action);
                    self.sync_focus_out();
                    return true;
                }
            }
            return self.handle_key_subagent_inspector(key);
        }
        if let Some(action) = self.ui_prefs.keymap.match_write_key(key) {
            self.execute_bindable_action(action);
            self.sync_focus_out();
            return true;
        }
        if no_ctrl_alt && key.code == KeyCode::Char('?') {
            self.open_help_modal();
            self.sync_focus_out();
            return true;
        }
        match (key.code, ctrl, alt) {
            (KeyCode::Esc, false, false) => {
                if self.interaction.pane_selection.is_some() {
                    self.clear_pane_selection();
                } else if !self.interaction.transcript_search.query.is_empty() {
                    self.interaction.transcript_search.clear();
                } else {
                    self.interaction.focused_pane = FocusedPane::Composer;
                }
                self.sync_focus_out();
                return true;
            }
            (KeyCode::Enter, false, false) => {
                self.interaction.focused_pane = FocusedPane::Composer;
                self.sync_focus_out();
                return true;
            }
            (KeyCode::Char('c' | 'C'), true, false) => {
                self.request_quit_with_confirm();
                self.sync_focus_out();
                return true;
            }
            (KeyCode::Char('/'), false, false) => {
                self.open_transcript_search(SearchDirection::Forward);
                self.sync_focus_out();
                return true;
            }
            (KeyCode::Char('n'), false, false)
                if !self.interaction.transcript_search.query.is_empty() =>
            {
                self.step_transcript_search(true);
                self.sync_focus_out();
                return true;
            }
            (KeyCode::Char('N'), false, false)
                if !self.interaction.transcript_search.query.is_empty() =>
            {
                self.step_transcript_search(false);
                self.sync_focus_out();
                return true;
            }
            (KeyCode::Char('o'), false, false) => {
                self.toggle_transcript_cards();
                self.sync_focus_out();
                return true;
            }
            (KeyCode::Up | KeyCode::Char('k'), false, false) if !shift => {
                self.scroll_target_transcript(TranscriptScroll::Up(1));
                return true;
            }
            (KeyCode::Down | KeyCode::Char('j'), false, false) if !shift => {
                self.scroll_target_transcript(TranscriptScroll::Down(1));
                return true;
            }
            (KeyCode::PageUp, false, false) | (KeyCode::Char('u' | 'U'), true, false) => {
                let step = self.half_page_scroll_lines();
                self.scroll_target_transcript(TranscriptScroll::Up(step));
                return true;
            }
            (KeyCode::PageDown, false, false) | (KeyCode::Char('d' | 'D'), true, false) => {
                let step = self.half_page_scroll_lines();
                self.scroll_target_transcript(TranscriptScroll::Down(step));
                return true;
            }
            (KeyCode::Home, false, false) => {
                self.scroll_target_transcript(TranscriptScroll::Top);
                return true;
            }
            (KeyCode::End | KeyCode::Char('G'), false, false) => {
                self.scroll_target_transcript(TranscriptScroll::Bottom);
                return true;
            }
            (KeyCode::Char('g'), false, false) => {
                if had_g_prefix {
                    self.scroll_target_transcript(TranscriptScroll::Top);
                } else {
                    self.interaction.pending_g_prefix = true;
                }
                return true;
            }
            _ => {}
        }

        self.sync_focus_out();
        false
    }
}
