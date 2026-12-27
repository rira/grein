use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::keymap::UNSUPPORTED_KEY_MODIFIERS;
use crate::ui::apply_edit_key_to;

use super::editing::is_paste_key;
use super::types::{App, AppAction, FocusedPane, TreeAction};

impl App {
    pub(super) fn handle_key_transcript_search(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        match (key.code, ctrl, alt) {
            (KeyCode::Esc, false, false) | (KeyCode::Char('c' | 'C'), true, false) => {
                self.interaction.transcript_search.clear();
            }
            (KeyCode::Enter, false, false) => {
                self.interaction.transcript_search.confirm();
                if !self.interaction.transcript_search.query.is_empty() {
                    self.recompute_transcript_search_and_scroll();
                }
            }
            _ if is_paste_key(key) => {
                self.paste_from_clipboard();
            }
            _ => {
                let outcome = apply_edit_key_to(
                    &mut self.interaction.transcript_search.query,
                    &mut self.interaction.transcript_search.cursor,
                    key,
                    true,
                );
                if outcome.text_changed() {
                    self.recompute_transcript_search_and_scroll();
                }
            }
        }
        self.sync_focus_out();
    }

    pub(super) fn sibling_or_group_child_target(
        &self,
        selected_id: &str,
    ) -> (Option<String>, Option<String>) {
        if self.is_group_thread(selected_id) {
            (Some(selected_id.to_string()), None)
        } else {
            (
                self.effective_parent_id_for(selected_id),
                self.inherited_cwd_for(selected_id),
            )
        }
    }

    fn after_tree_cursor_moved(&mut self) {
        self.clear_pane_selection();
        self.reset_trace_inspector_state();
        self.reset_stage_overlays();
        let selected_node = self
            .thread_store
            .tree
            .selected_index()
            .and_then(|idx| self.thread_store.tree.nodes.get(idx))
            .cloned();
        match selected_node {
            Some(crate::ui::tree::TreeNode::Subagent {
                parent_thread_id,
                subagent_id,
                ..
            }) => {
                self.inspect_subagent(parent_thread_id, subagent_id);
            }
            _ => {
                self.clear_inspected_subagent();
            }
        }
        let (sel_id, _) = self.selected_tree_thread_info();
        self.maybe_request_pty_snapshot(&sel_id);
        self.maybe_queue_terminal_resize();
    }

    pub fn handle_key_tree(&mut self, key: KeyEvent) -> Option<TreeAction> {
        self.handle_key_tree_with_prefix(key, false)
    }

    pub(super) fn handle_key_tree_with_prefix(
        &mut self,
        key: KeyEvent,
        had_g_prefix: bool,
    ) -> Option<TreeAction> {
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
        if self.interaction.focused_pane != FocusedPane::Tree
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
            self.ui_prefs.sidebar_unhidden_by_manage = false;
        }

        match (key.code, shift) {
            (KeyCode::Down, false) | (KeyCode::Char('j'), _) if no_ctrl_alt => {
                if !self.thread_store.tree.nodes.is_empty() {
                    let curr = self.thread_store.tree.selected_index().unwrap_or(0);
                    if curr + 1 < self.thread_store.tree.nodes.len() {
                        self.thread_store.tree.select_index(curr + 1);
                        self.after_tree_cursor_moved();
                    }
                }
                None
            }
            (KeyCode::Up, false) | (KeyCode::Char('k'), _) if no_ctrl_alt => {
                if !self.thread_store.tree.nodes.is_empty() {
                    let curr = self.thread_store.tree.selected_index().unwrap_or(0);
                    if curr > 0 {
                        self.thread_store.tree.select_index(curr - 1);
                        self.after_tree_cursor_moved();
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
            (KeyCode::Home, false) if no_ctrl_alt => {
                if !self.thread_store.tree.nodes.is_empty() {
                    if self.thread_store.tree.selected_index() != Some(0) {
                        self.thread_store.tree.select_index(0);
                        self.after_tree_cursor_moved();
                    } else {
                        let (sel_id, _) = self.selected_tree_thread_info();
                        self.maybe_request_pty_snapshot(&sel_id);
                        self.maybe_queue_terminal_resize();
                    }
                }
                None
            }
            (KeyCode::End, false) if no_ctrl_alt => {
                if !self.thread_store.tree.nodes.is_empty() {
                    let last = self.thread_store.tree.nodes.len() - 1;
                    if self.thread_store.tree.selected_index() != Some(last) {
                        self.thread_store.tree.select_index(last);
                        self.after_tree_cursor_moved();
                    } else {
                        let (sel_id, _) = self.selected_tree_thread_info();
                        self.maybe_request_pty_snapshot(&sel_id);
                        self.maybe_queue_terminal_resize();
                    }
                }
                None
            }
            (KeyCode::Char('g'), _) if no_ctrl_alt => {
                if had_g_prefix {
                    if !self.thread_store.tree.nodes.is_empty() {
                        if self.thread_store.tree.selected_index() != Some(0) {
                            self.thread_store.tree.select_index(0);
                            self.after_tree_cursor_moved();
                        } else {
                            let (sel_id, _) = self.selected_tree_thread_info();
                            self.maybe_request_pty_snapshot(&sel_id);
                            self.maybe_queue_terminal_resize();
                        }
                    }
                    self.interaction.pending_g_prefix = false;
                } else {
                    self.interaction.pending_g_prefix = true;
                }
                None
            }
            (KeyCode::Char('G'), _) if no_ctrl_alt => {
                if !self.thread_store.tree.nodes.is_empty() {
                    let last = self.thread_store.tree.nodes.len() - 1;
                    if self.thread_store.tree.selected_index() != Some(last) {
                        self.thread_store.tree.select_index(last);
                        self.after_tree_cursor_moved();
                    } else {
                        let (sel_id, _) = self.selected_tree_thread_info();
                        self.maybe_request_pty_snapshot(&sel_id);
                        self.maybe_queue_terminal_resize();
                    }
                }
                None
            }
            (KeyCode::Char('f'), _) if no_ctrl_alt => {
                if self.guard_virtual_subagent_mutation() {
                    return None;
                }
                let (source_thread_id, _) = self.selected_tree_thread_info();
                self.interaction.status_notice = None;
                if self.is_group_thread(&source_thread_id) {
                    self.pending_actions
                        .push_back(AppAction::CreateAgentThread {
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
                if self.guard_virtual_subagent_mutation() {
                    return None;
                }
                let (sel_id, _) = self.selected_tree_thread_info();
                self.interaction.status_notice = None;
                let (parent_thread_id, cwd) = self.sibling_or_group_child_target(&sel_id);
                match parent_thread_id {
                    Some(pid) => {
                        self.pending_actions
                            .push_back(AppAction::CreateAgentThread {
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
                if self.guard_virtual_subagent_mutation() {
                    return None;
                }
                let (sel_id, _) = self.selected_tree_thread_info();
                let (parent_thread_id, cwd) = self.sibling_or_group_child_target(&sel_id);
                self.dispatch_create_terminal(parent_thread_id, cwd);
                None
            }
            (KeyCode::Char('r'), _) if no_ctrl_alt => {
                if self.guard_virtual_subagent_mutation() {
                    return None;
                }
                self.begin_inline_rename();
                None
            }
            (KeyCode::Char('d'), _) if no_ctrl_alt => {
                let selected_subagent = if self.worktree_panel.sidebar_view
                    == super::types::SidebarView::Grein
                {
                    self.thread_store
                        .tree
                        .selected_index()
                        .and_then(|idx| self.thread_store.tree.nodes.get(idx))
                        .and_then(|node| match node {
                            crate::ui::tree::TreeNode::Subagent {
                                parent_thread_id,
                                subagent_id,
                                status,
                                ..
                            } => Some((
                                Some((parent_thread_id.clone(), subagent_id.clone(), *status)),
                                None,
                            )),
                            crate::ui::tree::TreeNode::SubagentGroup {
                                parent_thread_id, ..
                            } => Some((None, Some(parent_thread_id.clone()))),
                            _ => None,
                        })
                } else {
                    None
                };
                match selected_subagent {
                    Some((Some((parent_thread_id, subagent_id, status)), None)) => {
                        if status == crate::engine_port::SubagentStatus::Running {
                            self.set_persistent_notice("Running subagents cannot be dismissed");
                        } else if self
                            .dismiss_terminal_subagent_local(&parent_thread_id, &subagent_id)
                        {
                            self.pending_actions.push_back(AppAction::DismissSubagent {
                                thread_id: parent_thread_id,
                                subagent_id,
                            });
                        }
                    }
                    Some((None, Some(parent_thread_id))) => {
                        self.prune_terminal_subagents_local(&parent_thread_id);
                        self.pending_actions
                            .push_back(AppAction::DismissTerminalSubagents {
                                thread_id: parent_thread_id,
                            });
                    }
                    _ => {
                        let (thread_id, _) = self.selected_tree_thread_info();
                        self.confirm_delete_thread(thread_id);
                    }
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
                match self
                    .thread_store
                    .tree
                    .selected_index()
                    .and_then(|idx| self.thread_store.tree.nodes.get(idx))
                {
                    Some(crate::ui::tree::TreeNode::SubagentGroup {
                        parent_thread_id, ..
                    }) => {
                        let pid = parent_thread_id.clone();
                        self.toggle_subagent_group_expand(&pid);
                    }
                    Some(crate::ui::tree::TreeNode::Subagent { .. }) => {}
                    _ => {
                        let (sel_id, _) = self.selected_tree_thread_info();
                        self.toggle_tree_fold(&sel_id);
                    }
                }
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
}
