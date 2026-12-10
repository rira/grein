use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use crate::keymap::{BindableAction, UNSUPPORTED_KEY_MODIFIERS};
use crate::search::SearchDirection;

use super::editing::{is_altgr_char, is_paste_key};
use super::transcript_ops::TranscriptScroll;
use super::types::{
    ActiveModal, App, AppAction, FocusedPane, PendingThreadDelete, SidebarView, TreeAction,
};

impl App {
    fn handle_key_transcript_search(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        match (key.code, ctrl, alt) {
            (KeyCode::Esc, false, false) | (KeyCode::Char('c' | 'C'), true, false) => {
                self.transcript_search.clear();
            }
            (KeyCode::Enter, false, false) => {
                self.transcript_search.confirm();
                if !self.transcript_search.query.is_empty() {
                    self.recompute_transcript_search_and_scroll();
                }
            }
            (KeyCode::Backspace, false, false) => {
                self.transcript_search.query.pop();
                self.recompute_transcript_search_and_scroll();
            }
            _ if is_paste_key(key) => {
                self.paste_from_clipboard();
            }
            (KeyCode::Char(c), _, _) if is_altgr_char(c, ctrl, alt) => {
                self.transcript_search.query.push(c);
                self.recompute_transcript_search_and_scroll();
            }
            _ => {}
        }
        self.sync_focus_out();
    }

    fn sibling_or_group_child_target(&self, selected_id: &str) -> (Option<String>, Option<String>) {
        if self.is_group_thread(selected_id) {
            (Some(selected_id.to_string()), None)
        } else {
            (
                self.effective_parent_id_for(selected_id),
                self.inherited_cwd_for(selected_id),
            )
        }
    }

    pub fn handle_key_tree(&mut self, key: KeyEvent) -> Option<TreeAction> {
        self.handle_key_tree_with_prefix(key, false)
    }

    fn handle_key_tree_with_prefix(
        &mut self,
        key: KeyEvent,
        had_g_prefix: bool,
    ) -> Option<TreeAction> {
        self.sync_focus_in();
        if self.active_is_group()
            && matches!(
                self.focused_pane,
                FocusedPane::Composer | FocusedPane::Terminal
            )
        {
            self.focused_pane = FocusedPane::Tree;
            self.sidebar_hidden = false;
            self.sync_focus_out();
        }
        if self.focused_pane != FocusedPane::Tree
            || key.modifiers.intersects(UNSUPPORTED_KEY_MODIFIERS)
        {
            return None;
        }

        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let no_ctrl_alt = !key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        if !(!alt && matches!(key.code, KeyCode::Char('z' | 'Z'))) {
            self.sidebar_unhidden_by_manage = false;
        }

        match (key.code, shift) {
            (KeyCode::Down, false) | (KeyCode::Char('j'), _) if no_ctrl_alt => {
                if !self.tree.nodes.is_empty() {
                    let curr = self.tree.selected_index().unwrap_or(0);
                    if curr + 1 < self.tree.nodes.len() {
                        self.tree.select_index(curr + 1);
                        self.clear_pane_selection();
                        let (sel_id, _) = self.selected_tree_thread_info();
                        self.maybe_request_pty_snapshot(&sel_id);
                    }
                }
                None
            }
            (KeyCode::Up, false) | (KeyCode::Char('k'), _) if no_ctrl_alt => {
                if !self.tree.nodes.is_empty() {
                    let curr = self.tree.selected_index().unwrap_or(0);
                    if curr > 0 {
                        self.tree.select_index(curr - 1);
                        self.clear_pane_selection();
                        let (sel_id, _) = self.selected_tree_thread_info();
                        self.maybe_request_pty_snapshot(&sel_id);
                    }
                }
                None
            }
            (KeyCode::Char('J'), _) if no_ctrl_alt => {
                self.switch_root(true);
                None
            }
            (KeyCode::Char('K'), _) if no_ctrl_alt => {
                self.switch_root(false);
                None
            }
            (KeyCode::Char('g'), _) if no_ctrl_alt => {
                if had_g_prefix {
                    if !self.tree.nodes.is_empty() {
                        if self.tree.selected_index() != Some(0) {
                            self.clear_pane_selection();
                        }
                        self.tree.select_index(0);
                        let (sel_id, _) = self.selected_tree_thread_info();
                        self.maybe_request_pty_snapshot(&sel_id);
                    }
                    self.pending_g_prefix = false;
                } else {
                    self.pending_g_prefix = true;
                }
                None
            }
            (KeyCode::Char('G'), _) if no_ctrl_alt => {
                if !self.tree.nodes.is_empty() {
                    let last = self.tree.nodes.len() - 1;
                    if self.tree.selected_index() != Some(last) {
                        self.clear_pane_selection();
                    }
                    self.tree.select_index(last);
                    let (sel_id, _) = self.selected_tree_thread_info();
                    self.maybe_request_pty_snapshot(&sel_id);
                }
                None
            }
            (KeyCode::Char('f'), _) if no_ctrl_alt => {
                let (source_thread_id, _) = self.selected_tree_thread_info();
                self.status_notice = None;
                if self.is_group_thread(&source_thread_id) {
                    self.pending_actions.push_back(AppAction::CreateAgentThread {
                        title: None,
                        cwd: None,
                        parent_thread_id: Some(source_thread_id),
                        agent_provider: None,
                    });
                } else {
                    self.pending_actions.push_back(AppAction::ForkBranch {
                        source_thread_id,
                        title: None,
                    });
                }
                None
            }
            (KeyCode::Char('z' | 'Z'), _) if !alt => {
                self.toggle_manage_zoom_from_z();
                None
            }
            (KeyCode::Char('a'), false) if no_ctrl_alt => {
                let (sel_id, _) = self.selected_tree_thread_info();
                self.status_notice = None;
                let (parent_thread_id, cwd) = self.sibling_or_group_child_target(&sel_id);
                match parent_thread_id {
                    Some(pid) => {
                        self.pending_actions.push_back(AppAction::CreateAgentThread {
                            title: None,
                            cwd,
                            parent_thread_id: Some(pid),
                            agent_provider: None,
                        });
                    }
                    None => {
                        self.pending_actions
                            .push_back(AppAction::CreateRoot { title: None, cwd });
                    }
                }
                None
            }
            (KeyCode::Char('s'), _) if no_ctrl_alt => {
                let (sel_id, _) = self.selected_tree_thread_info();
                let (parent_thread_id, cwd) = self.sibling_or_group_child_target(&sel_id);
                self.dispatch_create_terminal(parent_thread_id, cwd);
                None
            }
            (KeyCode::Char('r'), _) if no_ctrl_alt => {
                self.begin_inline_rename();
                None
            }
            (KeyCode::Char('d'), _) if no_ctrl_alt => {
                if self.threads.len() <= 1 {
                    self.status_notice = Some("Cannot delete the only context".to_string());
                } else {
                    let (thread_id, title) = self.selected_tree_thread_info();
                    self.pending_thread_delete = Some(PendingThreadDelete { thread_id, title });
                }
                None
            }
            (KeyCode::Char('H'), _) if no_ctrl_alt => {
                self.collapse_all_in_tree();
                None
            }
            (KeyCode::Char('L'), _) if no_ctrl_alt => {
                self.expand_all_in_tree();
                None
            }
            (KeyCode::Char(' '), _) if no_ctrl_alt => {
                let (sel_id, _) = self.selected_tree_thread_info();
                self.toggle_tree_fold(&sel_id);
                None
            }
            (KeyCode::Left, false) | (KeyCode::Char('h'), _) if no_ctrl_alt => {
                self.fold_or_jump_parent_in_tree();
                None
            }
            (KeyCode::Right, false) | (KeyCode::Char('l'), _) if no_ctrl_alt => {
                let _ = self.expand_or_step_child_in_tree();
                None
            }
            (KeyCode::Enter, _) => self.activate_selected_tree_node(),
            _ => None,
        }
    }

    pub fn handle_key_event(&mut self, key: KeyEvent) -> bool {
        if key.kind == KeyEventKind::Release {
            return false;
        }
        if is_paste_key(key) && key.modifiers.contains(KeyModifiers::SUPER) {
            self.sync_focus_in();
            let in_color_input = self.top_modal() == Some(ActiveModal::Settings)
                && self.theme_picker.as_ref().is_some_and(|p| {
                    p.active_tab == crate::theme::SettingsModalTab::Colors
                        && p.color_input.is_some()
                });
            let in_palette = self.top_modal() == Some(ActiveModal::Palette);
            let in_session_picker = self.top_modal() == Some(ActiveModal::SessionPicker);
            let in_quick_switcher = self.top_modal() == Some(ActiveModal::QuickSwitcher);
            let in_help_filter =
                self.top_modal() == Some(ActiveModal::Help) && self.help_filter_active;
            let in_search = !self.has_active_modal() && self.transcript_search.editing;
            let in_rename = !self.has_active_modal()
                && self.focused_pane == FocusedPane::Tree
                && self.rename_prompt.is_some();
            let in_wt_filter = !self.has_active_modal()
                && self.focused_pane == FocusedPane::Tree
                && self.sidebar_view == SidebarView::Worktrees
                && self.worktree_filter_active;
            let in_terminal = !self.has_active_modal()
                && !self.active_is_group()
                && !self.transcript_search.editing
                && self.focused_pane == FocusedPane::Terminal
                && !self.is_terminal_exited(&self.active_thread_id);
            let in_composer = !self.has_active_modal()
                && !self.active_is_group()
                && !self.transcript_search.editing
                && self.focused_pane == FocusedPane::Composer;
            if in_color_input
                || in_palette
                || in_session_picker
                || in_quick_switcher
                || in_help_filter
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
        if !self.has_active_modal()
            && self.has_copyable_selection()
            && matches!(key.code, KeyCode::Char('c' | 'C'))
            && key.modifiers.contains(KeyModifiers::SUPER)
            && !key.modifiers.intersects(
                KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::HYPER | KeyModifiers::META,
            )
        {
            self.sync_focus_in();
            self.pending_g_prefix = false;
            self.copy_active_selection();
            self.sync_focus_out();
            return true;
        }
        if key.modifiers.intersects(UNSUPPORTED_KEY_MODIFIERS) {
            return false;
        }
        self.sync_focus_in();
        if self.active_is_group()
            && matches!(
                self.focused_pane,
                FocusedPane::Composer | FocusedPane::Terminal
            )
        {
            self.focused_pane = FocusedPane::Tree;
            self.sidebar_hidden = false;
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

        if ctrl && !alt && shift && matches!(key.code, KeyCode::Char('c' | 'C')) {
            if self.has_copyable_selection() {
                self.pending_g_prefix = false;
                self.copy_active_selection();
            }
            self.sync_focus_out();
            return true;
        }

        if ctrl && !alt && !shift && matches!(key.code, KeyCode::Char('c' | 'C'))
            && self.has_copyable_selection()
        {
            self.pending_g_prefix = false;
            self.copy_active_selection();
            self.sync_focus_out();
            return true;
        }

        // 2. WRITE Mode (Terminal & Composer unified minimal intercepts)
        if matches!(
            self.focused_pane,
            FocusedPane::Terminal | FocusedPane::Composer
        ) {
            self.pending_g_prefix = false;
            if let Some(action) = self.keymap.match_write_key(key) {
                let pty_passthrough = (self.focused_pane == FocusedPane::Terminal
                    && action == BindableAction::ToggleCards)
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

            if self.focused_pane == FocusedPane::Terminal {
                if self.is_terminal_exited(&self.active_thread_id) {
                    if key.code == KeyCode::Esc && no_ctrl_alt {
                        if self.pane_selection.is_some() {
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
                            thread_id: self.active_thread_id.clone(),
                            rows,
                            cols,
                        });
                        self.sync_focus_out();
                        return true;
                    }
                    self.sync_focus_out();
                    return true;
                }
                if key.code == KeyCode::Esc && no_ctrl_alt && !shift && self.pane_selection.is_some()
                {
                    self.clear_pane_selection();
                    self.sync_focus_out();
                    return true;
                }
                let app_cursor = self
                    .pty_screens
                    .get(&self.active_thread_id)
                    .is_some_and(|s| s.application_cursor);
                if let Some(bytes) = crate::vt_input::encode_key_event(key, app_cursor) {
                    if !bytes.is_empty() {
                        self.pending_actions.push_back(AppAction::PtyWrite {
                            thread_id: self.active_thread_id.clone(),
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
            if self.worktree_autocomplete_open && self.handle_key_worktree_autocomplete(key) {
                self.sync_focus_out();
                return true;
            }
            if ctrl && !alt && !shift && matches!(key.code, KeyCode::Char('c' | 'C')) {
                if self.active_thread_is_busy() {
                    self.status_notice = Some("Cancelling active turn...".to_string());
                    self.pending_actions.push_back(AppAction::CancelTurn {
                        thread_id: self.active_thread_id.clone(),
                    });
                } else if !self.input_buffer.is_empty() || !self.pending_attachments.is_empty() {
                    let had_text = !self.input_buffer.is_empty();
                    self.input_buffer.clear();
                    self.pending_attachments.clear();
                    self.cursor_position = 0;
                    self.composer_history.reset_navigation();
                    self.composer_desired_col = None;
                    self.worktree_autocomplete_open = false;
                    self.worktree_autocomplete_idx = 0;
                    self.composer_completion = None;
                    self.composer_completion_dismissed = false;
                    self.slash_popup_idx = 0;
                    self.slash_popup_dismissed = false;
                    self.status_notice = Some(if had_text {
                        "Cleared input".to_string()
                    } else {
                        "Cleared attachments".to_string()
                    });
                } else {
                    let manage_hint = self.keymap.display_for(BindableAction::EnterManageMode);
                    self.status_notice =
                        Some(format!("Use {manage_hint} then q (or /:quit) to exit"));
                }
                self.sync_focus_out();
                return true;
            }
            if no_ctrl_alt && key.code == KeyCode::Esc {
                if self.worktree_autocomplete_open {
                    self.worktree_autocomplete_open = false;
                } else if self.has_visible_slash_popup() {
                    self.slash_popup_dismissed = true;
                    self.composer_completion = None;
                    self.composer_completion_dismissed = true;
                } else if self.active_thread_is_busy() {
                    self.status_notice = Some("Cancelling active turn...".to_string());
                    self.pending_actions.push_back(AppAction::CancelTurn {
                        thread_id: self.active_thread_id.clone(),
                    });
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
                    .composer_completion
                    .as_ref()
                    .and_then(|c| c.active())
                    .is_some()
            {
                if let Some(action) = self.keymap.match_composer_completion_key(key) {
                    match action {
                        BindableAction::AcceptCompletion => {
                            self.accept_composer_completion();
                            self.sync_focus_out();
                            return true;
                        }
                        BindableAction::NextCompletion => {
                            if let Some(ref mut ac) = self.composer_completion {
                                ac.step_next();
                            }
                            self.sync_focus_out();
                            return true;
                        }
                        BindableAction::PrevCompletion => {
                            if let Some(ref mut ac) = self.composer_completion {
                                ac.step_prev();
                            }
                            self.sync_focus_out();
                            return true;
                        }
                        BindableAction::DismissCompletion => {
                            self.composer_completion = None;
                            self.composer_completion_dismissed = true;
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

        let had_g_prefix = std::mem::take(&mut self.pending_g_prefix);

        // 3. MANAGE Mode (FocusedPane::Tree)
        if self.focused_pane == FocusedPane::Tree {
            if self.rename_prompt.is_some() {
                self.sidebar_unhidden_by_manage = false;
                self.handle_key_rename_prompt(key);
                self.sync_focus_out();
                return true;
            }
            if self.sidebar_view == SidebarView::Worktrees && self.worktree_filter_active {
                self.sidebar_unhidden_by_manage = false;
                match (key.code, ctrl, alt) {
                    (KeyCode::Esc, false, false) => {
                        self.worktree_filter_active = false;
                        self.worktree_filter_query.clear();
                        self.clamp_worktree_selection();
                        self.maybe_fetch_selected_worktree_diff(false);
                    }
                    (KeyCode::Char('c' | 'C'), true, false) => {
                        self.worktree_filter_active = false;
                        self.worktree_filter_query.clear();
                        self.clamp_worktree_selection();
                        self.maybe_fetch_selected_worktree_diff(false);
                    }
                    (KeyCode::Enter | KeyCode::Down | KeyCode::Up, false, false)
                        if !shift || key.code == KeyCode::Enter =>
                    {
                        self.worktree_filter_active = false;
                        self.clamp_worktree_selection();
                        self.maybe_fetch_selected_worktree_diff(false);
                    }
                    (KeyCode::Backspace, false, false) => {
                        self.worktree_filter_query.pop();
                        self.clamp_worktree_selection();
                        self.maybe_fetch_selected_worktree_diff(false);
                    }
                    _ if is_paste_key(key) => {
                        self.paste_from_clipboard();
                    }
                    (KeyCode::Char(c), _, _) if is_altgr_char(c, ctrl, alt) => {
                        self.worktree_filter_query.push(c);
                        self.clamp_worktree_selection();
                        self.maybe_fetch_selected_worktree_diff(false);
                    }
                    _ => {}
                }
                self.sync_focus_out();
                return true;
            }
            if self.transcript_search.editing {
                self.sidebar_unhidden_by_manage = false;
                self.handle_key_transcript_search(key);
                return true;
            }

            // Tab switches between Grein and Worktrees sidebar views
            if no_ctrl_alt && key.code == KeyCode::Tab {
                self.sidebar_unhidden_by_manage = false;
                self.toggle_worktrees_sidebar_view();
                return true;
            }

            // Help via ?
            if no_ctrl_alt && key.code == KeyCode::Char('?') {
                self.sidebar_unhidden_by_manage = false;
                self.open_help_modal();
                self.sync_focus_out();
                return true;
            }

            // Sidebar Command Palette (:, or p in Worktrees) and Pin/Unpin (p in Grein)
            if no_ctrl_alt && key.code == KeyCode::Char(':') {
                self.sidebar_unhidden_by_manage = false;
                self.open_command_palette("");
                self.sync_focus_out();
                return true;
            }
            if no_ctrl_alt && !shift && key.code == KeyCode::Char('o') {
                self.sidebar_unhidden_by_manage = false;
                self.open_quick_switcher();
                self.sync_focus_out();
                return true;
            }
            if no_ctrl_alt && !shift && key.code == KeyCode::Char('m') {
                self.sidebar_unhidden_by_manage = false;
                self.set_mouse_capture_enabled(!self.mouse_capture);
                self.sync_focus_out();
                return true;
            }
            if no_ctrl_alt && !shift && key.code == KeyCode::Char('p') {
                self.sidebar_unhidden_by_manage = false;
                if self.sidebar_view == SidebarView::Worktrees {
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
            if self.sidebar_view == SidebarView::Grein
                && no_ctrl_alt
                && !shift
                && key.code == KeyCode::Char('w')
            {
                self.sidebar_unhidden_by_manage = false;
                self.handle_manage_cycle_split_pane();
                self.sync_focus_out();
                return true;
            }

            // Quit (with confirm if busy agents or live PTYs)
            if (no_ctrl_alt && !shift && key.code == KeyCode::Char('q'))
                || (ctrl && !alt && matches!(key.code, KeyCode::Char('c' | 'C')))
            {
                self.sidebar_unhidden_by_manage = false;
                self.request_quit_with_confirm();
                self.sync_focus_out();
                return true;
            }

            // Plain 1..9 jumps directly to depth-0 root 1..9 and enters WRITE
            if no_ctrl_alt && !shift {
                if let KeyCode::Char(c @ '1'..='9') = key.code {
                    self.sidebar_unhidden_by_manage = false;
                    self.select_root_by_index((c as u8 - b'0') as usize);
                    self.sync_focus_out();
                    return true;
                }
            }

            // Check keymap bindings in MANAGE too (Ctrl+G exits MANAGE -> WRITE;
            // Ctrl+Shift+P opens Command Palette; user-bound shortcuts also fire)
            if let Some(action) = self.keymap.match_write_key(key) {
                let is_grein_tree_step = matches!(
                    action,
                    BindableAction::TreeUp
                        | BindableAction::TreeDown
                        | BindableAction::TreeParent
                        | BindableAction::TreeChild
                );
                if !(self.sidebar_view == SidebarView::Worktrees && is_grein_tree_step) {
                    self.sidebar_unhidden_by_manage = false;
                    self.execute_bindable_action(action);
                    self.sync_focus_out();
                    return true;
                }
            }

            // Right-pane preview scrolling (Ctrl+U/D & PageUp/PageDown half-page, Ctrl+B/F full-page)
            match (key.code, ctrl, alt, shift) {
                (KeyCode::Char('u' | 'U'), true, false, _)
                | (KeyCode::PageUp, false, false, false) => {
                    self.sidebar_unhidden_by_manage = false;
                    let step = self.half_page_scroll_lines();
                    self.scroll_manage_preview(false, step);
                    self.sync_focus_out();
                    return true;
                }
                (KeyCode::Char('d' | 'D'), true, false, _)
                | (KeyCode::PageDown, false, false, false) => {
                    self.sidebar_unhidden_by_manage = false;
                    let step = self.half_page_scroll_lines();
                    self.scroll_manage_preview(true, step);
                    self.sync_focus_out();
                    return true;
                }
                (KeyCode::Char('b' | 'B'), true, false, _) => {
                    self.sidebar_unhidden_by_manage = false;
                    let step = self.full_page_scroll_lines();
                    self.scroll_manage_preview(false, step);
                    self.sync_focus_out();
                    return true;
                }
                (KeyCode::Char('f' | 'F'), true, false, _) => {
                    self.sidebar_unhidden_by_manage = false;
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

            self.sidebar_unhidden_by_manage = false;

            // View-specific MANAGE controls
            if self.sidebar_view == SidebarView::Worktrees {
                if no_ctrl_alt && key.code == KeyCode::Char('/') {
                    self.worktree_filter_active = true;
                    self.sync_focus_out();
                    return true;
                }
                if no_ctrl_alt && key.code == KeyCode::Esc {
                    if self.pane_selection.is_some() {
                        self.clear_pane_selection();
                    } else if !self.worktree_filter_query.is_empty() {
                        self.worktree_filter_query.clear();
                        self.clamp_worktree_selection();
                        self.maybe_fetch_selected_worktree_diff(false);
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
                    KeyCode::Char('n') if !self.transcript_search.query.is_empty() => {
                        self.step_transcript_search(true);
                        self.sync_focus_out();
                        return true;
                    }
                    KeyCode::Char('N') if !self.transcript_search.query.is_empty() => {
                        self.step_transcript_search(false);
                        self.sync_focus_out();
                        return true;
                    }
                    KeyCode::Esc => {
                        if self.pane_selection.is_some() {
                            self.clear_pane_selection();
                        } else if !self.transcript_search.query.is_empty() {
                            self.transcript_search.clear();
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
        if self.transcript_search.editing {
            self.handle_key_transcript_search(key);
            return true;
        }
        if let Some(action) = self.keymap.match_write_key(key) {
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
                if self.pane_selection.is_some() {
                    self.clear_pane_selection();
                } else if !self.transcript_search.query.is_empty() {
                    self.transcript_search.clear();
                } else {
                    self.focused_pane = FocusedPane::Composer;
                }
                self.sync_focus_out();
                return true;
            }
            (KeyCode::Enter, false, false) => {
                self.focused_pane = FocusedPane::Composer;
                self.sync_focus_out();
                return true;
            }
            (KeyCode::Char('q'), false, false) | (KeyCode::Char('c' | 'C'), true, false) => {
                self.request_quit_with_confirm();
                self.sync_focus_out();
                return true;
            }
            (KeyCode::Char('/'), false, false) => {
                self.open_transcript_search(SearchDirection::Forward);
                self.sync_focus_out();
                return true;
            }
            (KeyCode::Char('n'), false, false) if !self.transcript_search.query.is_empty() => {
                self.step_transcript_search(true);
                self.sync_focus_out();
                return true;
            }
            (KeyCode::Char('N'), false, false) if !self.transcript_search.query.is_empty() => {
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
                    self.pending_g_prefix = true;
                }
                return true;
            }
            _ => {}
        }

        self.sync_focus_out();
        false
    }
}
