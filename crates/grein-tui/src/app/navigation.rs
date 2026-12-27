use std::collections::HashSet;

use crate::ui::{compute_ordered_thread_entries, OrderedThreadEntry};

use super::types::{App, FocusedPane, SidebarView, ThreadItem, TreeAction};

fn step_wrapped(pos: usize, len: usize, forward: bool) -> usize {
    if forward {
        (pos + 1) % len
    } else {
        (pos + len - 1) % len
    }
}

impl App {
    pub(super) fn focus_tree(&mut self) {
        let leaving_composer = self.interaction.focused_pane == FocusedPane::Composer;
        self.interaction.rename_prompt = None;
        if self.modals.is_palette_active() {
            self.modals.active = None;
        }
        self.worktree_panel.worktree_filter_active = false;
        self.interaction.transcript_search.editing = false;
        self.composer.composer_desired_col = None;
        self.interaction.pending_g_prefix = false;
        self.interaction.focused_pane = FocusedPane::Tree;
        let was_hidden = self.ui_prefs.sidebar_hidden;
        self.ui_prefs.sidebar_hidden = false;
        self.ui_prefs.sidebar_unhidden_by_manage = was_hidden;
        self.sync_focus_out();
        if leaving_composer {
            self.promote_eligible_deferred_permissions();
        }
        self.maybe_queue_terminal_resize();
    }

    pub(super) fn open_or_jump_to_terminal(&mut self) {
        self.interaction.rename_prompt = None;
        self.ui_prefs.sidebar_unhidden_by_manage = false;
        let target_id = if self.interaction.focused_pane == FocusedPane::Tree
            && self.worktree_panel.sidebar_view == SidebarView::Grein
        {
            self.selected_tree_thread_info().0
        } else {
            self.thread_store.active_thread_id.clone()
        };
        if let Some(term_id) = self.find_existing_terminal_for(&target_id) {
            if term_id != self.thread_store.active_thread_id {
                let _ = self.request_activate_thread(&term_id, true);
            } else {
                self.maybe_request_pty_snapshot(&term_id);
                self.maybe_queue_terminal_resize();
                self.interaction.focused_pane = FocusedPane::Terminal;
                self.sync_focus_out();
            }
        } else {
            self.dispatch_create_terminal(Some(target_id), None);
            self.sync_focus_out();
        }
    }

    pub(crate) fn sync_focus_for_active_thread(&mut self) {
        if self.active_is_group() {
            if matches!(
                self.interaction.focused_pane,
                FocusedPane::Composer | FocusedPane::Terminal
            ) {
                self.interaction.focused_pane = FocusedPane::Tree;
                self.ui_prefs.sidebar_hidden = false;
                self.sync_focus_out();
            }
        } else if self.active_is_terminal() {
            if matches!(
                self.interaction.focused_pane,
                FocusedPane::Composer | FocusedPane::Transcript
            ) {
                self.interaction.focused_pane = FocusedPane::Terminal;
                self.sync_focus_out();
            }
        } else if self.interaction.focused_pane == FocusedPane::Terminal {
            self.interaction.focused_pane = FocusedPane::Composer;
            self.sync_focus_out();
        }
    }

    pub fn unfold_ancestors_for(&mut self, thread_id: &str) -> bool {
        let mut changed = false;
        let mut visited = HashSet::new();
        let mut cur = self
            .thread_store
            .thread_meta
            .get(thread_id)
            .and_then(|m| m.parent_thread_id.as_deref())
            .map(str::to_string);
        while let Some(pid) = cur {
            if !visited.insert(pid.clone()) {
                break;
            }
            if self.thread_store.collapsed_threads.remove(&pid) {
                changed = true;
            }
            cur = self
                .thread_store
                .thread_meta
                .get(&pid)
                .and_then(|m| m.parent_thread_id.as_deref())
                .map(str::to_string);
        }
        changed
    }

    pub fn thread_has_children(&self, thread_id: &str) -> bool {
        self.thread_store.tree_has_children.contains(thread_id)
            || self
                .thread_store
                .thread_subagents
                .get(thread_id)
                .is_some_and(|s| !s.is_empty())
            || self.thread_store.thread_meta.values().any(|m| {
                m.parent_thread_id.as_deref() == Some(thread_id)
                    && self.thread_store.contains_thread(&m.thread_id)
            })
    }

    pub fn toggle_subagent_group_expand(&mut self, parent_thread_id: &str) -> bool {
        if !self
            .interaction
            .expanded_subagent_groups
            .insert(parent_thread_id.to_string())
        {
            self.interaction
                .expanded_subagent_groups
                .remove(parent_thread_id);
        }
        super::tree_order::rebuild_tree_nodes(self);
        true
    }

    pub fn toggle_tree_fold(&mut self, thread_id: &str) -> bool {
        if !self.thread_has_children(thread_id) {
            return false;
        }
        if !self
            .thread_store
            .collapsed_threads
            .insert(thread_id.to_string())
        {
            self.thread_store.collapsed_threads.remove(thread_id);
        }
        super::tree_order::rebuild_tree_nodes(self);
        true
    }

    fn jump_to_parent_thread_node(&mut self, parent_thread_id: &str) -> bool {
        if let Some(parent_idx) = self.thread_store.tree.nodes.iter().position(
            |n| matches!(n, crate::ui::tree::TreeNode::Thread(t) if t.id == parent_thread_id),
        ) {
            self.thread_store.tree.select_index(parent_idx);
            self.clear_pane_selection();
            self.maybe_request_pty_snapshot(parent_thread_id);
            self.clear_inspected_subagent();
            return true;
        }
        false
    }

    pub fn fold_or_jump_parent_in_tree(&mut self) -> bool {
        let Some(idx) = self.thread_store.tree.selected_index() else {
            return false;
        };
        match self.thread_store.tree.nodes.get(idx).cloned() {
            Some(crate::ui::tree::TreeNode::Anchor(anchor)) => {
                self.jump_to_parent_thread_node(&anchor.thread_id)
            }
            Some(
                crate::ui::tree::TreeNode::Subagent {
                    parent_thread_id, ..
                }
                | crate::ui::tree::TreeNode::SubagentGroup {
                    parent_thread_id, ..
                },
            ) => self.jump_to_parent_thread_node(&parent_thread_id),
            Some(crate::ui::tree::TreeNode::Thread(thread)) => {
                if self.thread_has_children(&thread.id)
                    && !self.thread_store.collapsed_threads.contains(&thread.id)
                {
                    self.thread_store.collapsed_threads.insert(thread.id);
                    super::tree_order::rebuild_tree_nodes(self);
                    return true;
                }
                if let Some(parent_id) = self
                    .thread_store
                    .thread_meta
                    .get(&thread.id)
                    .and_then(|m| m.parent_thread_id.as_deref())
                    .map(str::to_string)
                {
                    return self.jump_to_parent_thread_node(&parent_id);
                }
                false
            }
            None => false,
        }
    }

    pub fn expand_or_step_child_in_tree(&mut self) -> bool {
        let Some(curr) = self.thread_store.tree.selected_index() else {
            return false;
        };
        let sel_id = match self.thread_store.tree.nodes.get(curr) {
            Some(crate::ui::tree::TreeNode::Thread(t)) => t.id.clone(),
            Some(crate::ui::tree::TreeNode::SubagentGroup {
                parent_thread_id, ..
            }) => {
                let parent_id = parent_thread_id.clone();
                return self.toggle_subagent_group_expand(&parent_id);
            }
            _ => return false,
        };
        if self.thread_store.collapsed_threads.remove(&sel_id) {
            super::tree_order::rebuild_tree_nodes(self);
            return true;
        }
        match self.thread_store.tree.nodes.get(curr + 1) {
            Some(crate::ui::tree::TreeNode::Thread(next_t))
                if self
                    .thread_store
                    .thread_meta
                    .get(&next_t.id)
                    .and_then(|m| m.parent_thread_id.as_deref())
                    == Some(sel_id.as_str()) =>
            {
                let next_id = next_t.id.clone();
                self.thread_store.tree.select_index(curr + 1);
                self.clear_pane_selection();
                self.clear_inspected_subagent();
                self.maybe_request_pty_snapshot(&next_id);
                return true;
            }
            Some(crate::ui::tree::TreeNode::Subagent {
                parent_thread_id,
                subagent_id,
                ..
            }) if parent_thread_id == &sel_id => {
                let parent_id = parent_thread_id.clone();
                let sa_id = subagent_id.clone();
                self.thread_store.tree.select_index(curr + 1);
                self.clear_pane_selection();
                self.inspect_subagent(parent_id, sa_id);
                return true;
            }
            Some(crate::ui::tree::TreeNode::SubagentGroup {
                parent_thread_id, ..
            }) if parent_thread_id == &sel_id => {
                self.thread_store.tree.select_index(curr + 1);
                self.clear_pane_selection();
                self.clear_inspected_subagent();
                return true;
            }
            _ => {}
        }
        false
    }

    pub fn collapse_all_in_tree(&mut self) {
        let (sel_id, _) = self.selected_tree_thread_info();
        let mut cur = sel_id;
        let mut visited = HashSet::new();
        while visited.insert(cur.clone()) {
            if let Some(parent_id) = self
                .thread_store
                .thread_meta
                .get(&cur)
                .and_then(|m| m.parent_thread_id.as_deref())
                .filter(|pid| *pid != cur && self.thread_store.contains_thread(pid))
            {
                cur = parent_id.to_string();
            } else {
                break;
            }
        }
        let mut parent_ids: HashSet<String> = self
            .thread_store
            .tree_has_children
            .iter()
            .filter(|id| self.thread_store.contains_thread(id.as_str()))
            .cloned()
            .collect();
        for (tid, subs) in &self.thread_store.thread_subagents {
            if !subs.is_empty() && self.thread_store.contains_thread(tid) {
                parent_ids.insert(tid.clone());
            }
        }
        for m in self.thread_store.thread_meta.values() {
            if let Some(pid) = m.parent_thread_id.as_deref() {
                if self.thread_store.contains_thread(&m.thread_id)
                    && self.thread_store.contains_thread(pid)
                {
                    parent_ids.insert(pid.to_string());
                }
            }
        }
        for id in parent_ids {
            self.thread_store.collapsed_threads.insert(id);
        }
        super::tree_order::rebuild_tree_nodes(self);
        if let Some(idx) = self
            .thread_store
            .tree
            .nodes
            .iter()
            .position(|n| matches!(n, crate::ui::tree::TreeNode::Thread(t) if t.id == cur))
        {
            if self.thread_store.tree.selected_index() != Some(idx) {
                self.clear_pane_selection();
            }
            self.thread_store.tree.select_index(idx);
            self.maybe_request_pty_snapshot(&cur);
        }
    }

    pub fn expand_all_in_tree(&mut self) {
        let (sel_id, _) = self.selected_tree_thread_info();
        self.thread_store.collapsed_threads.clear();
        super::tree_order::rebuild_tree_nodes(self);
        if let Some(idx) = self
            .thread_store
            .tree
            .nodes
            .iter()
            .position(|n| matches!(n, crate::ui::tree::TreeNode::Thread(t) if t.id == sel_id))
        {
            self.thread_store.tree.select_index(idx);
            self.maybe_request_pty_snapshot(&sel_id);
        }
    }

    pub(super) fn sync_focus_in(&mut self) {}

    pub(super) fn sync_focus_out(&mut self) {
        if self.interaction.focused_pane != FocusedPane::Tree {
            self.interaction.rename_prompt = None;
        }
        self.sync_worktree_autocomplete(false);
        if !self.composer.composer_autocomplete_enabled
            || self.composer.composer_completion_dismissed
            || self.worktree_panel.worktree_autocomplete_open
            || self.interaction.focused_pane != FocusedPane::Composer
            || self.has_active_modal()
        {
            self.composer.composer_completion = None;
        }
        self.sync_paste_context_generation();
    }

    pub fn focused_pane(&self) -> FocusedPane {
        self.interaction.focused_pane
    }

    pub fn focus(&self) -> FocusedPane {
        self.interaction.focused_pane
    }

    pub fn active_focus(&self) -> FocusedPane {
        self.interaction.focused_pane
    }

    pub fn set_focus(&mut self, pane: impl Into<FocusedPane>) {
        self.interaction.pending_g_prefix = false;
        let pane = pane.into();
        if pane == FocusedPane::Tree
            || (self.active_is_group()
                && matches!(pane, FocusedPane::Composer | FocusedPane::Terminal))
        {
            self.focus_tree();
        } else {
            let leaving_composer = self.interaction.focused_pane == FocusedPane::Composer
                && pane != FocusedPane::Composer;
            self.interaction.rename_prompt = None;
            if self.modals.is_palette_active() {
                self.modals.active = None;
            }
            self.worktree_panel.worktree_filter_active = false;
            self.interaction.transcript_search.editing = false;
            self.ui_prefs.sidebar_unhidden_by_manage = false;
            self.interaction.focused_pane = pane;
            self.sync_focus_out();
            if leaving_composer {
                self.promote_eligible_deferred_permissions();
            }
        }
    }

    pub fn set_focused_pane(&mut self, pane: impl Into<FocusedPane>) {
        self.set_focus(pane);
    }

    pub(super) fn activate_selected_tree_node(&mut self) -> Option<TreeAction> {
        self.interaction.rename_prompt = None;
        self.ui_prefs.sidebar_unhidden_by_manage = false;
        let Some(idx) = self.thread_store.tree.selected_index() else {
            self.interaction.focused_pane = if self.active_is_group() {
                self.ui_prefs.sidebar_hidden = false;
                FocusedPane::Tree
            } else if self.active_is_terminal() {
                FocusedPane::Terminal
            } else {
                FocusedPane::Composer
            };
            self.sync_focus_out();
            return None;
        };
        match self.thread_store.tree.nodes.get(idx).cloned() {
            Some(crate::ui::tree::TreeNode::Subagent {
                parent_thread_id,
                subagent_id,
                ..
            }) => {
                self.inspect_subagent(parent_thread_id, subagent_id);
                None
            }
            Some(crate::ui::tree::TreeNode::SubagentGroup {
                parent_thread_id, ..
            }) => {
                self.toggle_subagent_group_expand(&parent_thread_id);
                None
            }
            Some(crate::ui::tree::TreeNode::Anchor(anchor)) => {
                self.close_all_right_pane_previews();
                let id = anchor.id;
                let thread_id = anchor.thread_id;
                if thread_id != self.thread_store.active_thread_id
                    && self.thread_store.contains_thread(&thread_id)
                    && !self.request_activate_thread(&thread_id, false)
                {
                    return None;
                }
                self.thread_store
                    .tree
                    .set_active_anchor_id(Some(id.clone()));
                Some(TreeAction::ActivateAnchor(id))
            }
            Some(crate::ui::tree::TreeNode::Thread(thread)) => {
                self.close_all_right_pane_previews();
                if self.is_profile_root(&thread.id) {
                    let resolved = self.resolve_activation_target(&thread.id);
                    if resolved == thread.id
                        && thread.id == self.thread_store.active_thread_id
                        && self.thread_has_children(&thread.id)
                    {
                        self.toggle_tree_fold(&thread.id);
                        self.interaction.focused_pane = FocusedPane::Tree;
                        self.ui_prefs.sidebar_hidden = false;
                        self.sync_focus_out();
                        return None;
                    }
                    let enter_write = !self.is_group_thread(&resolved);
                    let _ = self.request_activate_thread(&resolved, enter_write);
                    return None;
                }
                if self.is_group_thread(&thread.id) {
                    let was_active = thread.id == self.thread_store.active_thread_id;
                    if !was_active {
                        if !self.request_activate_thread(&thread.id, false) {
                            return None;
                        }
                    } else {
                        if self.thread_has_children(&thread.id) {
                            self.toggle_tree_fold(&thread.id);
                        }
                        if self.split.is_split() {
                            self.split
                                .align_focus_with_active(Some(&self.thread_store.active_thread_id));
                        }
                    }
                    self.interaction.focused_pane = FocusedPane::Tree;
                    self.ui_prefs.sidebar_hidden = false;
                    self.sync_focus_out();
                    return None;
                }
                let _ = self.request_activate_thread(&thread.id, true);
                None
            }
            None => {
                self.interaction.focused_pane = if self.active_is_group() {
                    self.ui_prefs.sidebar_hidden = false;
                    FocusedPane::Tree
                } else if self.active_is_terminal() {
                    FocusedPane::Terminal
                } else {
                    FocusedPane::Composer
                };
                self.sync_focus_out();
                None
            }
        }
    }

    pub(super) fn toggle_composer_tree_focus(&mut self) {
        self.interaction.rename_prompt = None;
        if matches!(
            self.interaction.focused_pane,
            FocusedPane::Composer | FocusedPane::Terminal
        ) {
            self.focus_tree();
        } else if self.interaction.focused_pane == FocusedPane::Tree {
            self.ui_prefs.sidebar_unhidden_by_manage = false;
            if self.worktree_panel.sidebar_view == SidebarView::Worktrees {
                self.worktree_panel.worktree_filter_active = false;
                self.worktree_panel.sidebar_view = SidebarView::Grein;
                self.interaction.focused_pane = if self.active_is_group() {
                    FocusedPane::Tree
                } else if self.active_is_terminal() {
                    FocusedPane::Terminal
                } else {
                    FocusedPane::Composer
                };
                if self.split.is_split() && !self.active_is_group() {
                    self.split
                        .align_focus_with_active(Some(&self.thread_store.active_thread_id));
                }
                self.sync_focus_out();
                self.maybe_queue_terminal_resize();
            } else if self.ui_prefs.sidebar_hidden {
                self.focus_tree();
            } else if self.selected_tree_is_virtual_subagent() {
                if self.split.is_split() {
                    self.clear_inspected_subagent();
                    self.interaction.focused_pane = if self.active_is_group() {
                        FocusedPane::Tree
                    } else if self.active_is_terminal() {
                        FocusedPane::Terminal
                    } else {
                        FocusedPane::Composer
                    };
                    if !self.active_is_group() {
                        self.split
                            .align_focus_with_active(Some(&self.thread_store.active_thread_id));
                    }
                } else if self.interaction.inspected_subagent.is_some() {
                    self.interaction.focused_pane = FocusedPane::Transcript;
                } else {
                    self.interaction.focused_pane = if self.active_is_group() {
                        FocusedPane::Tree
                    } else if self.active_is_terminal() {
                        FocusedPane::Terminal
                    } else {
                        FocusedPane::Composer
                    };
                }
                self.sync_focus_out();
                self.maybe_queue_terminal_resize();
            } else {
                let _ = self.activate_selected_tree_node();
            }
        } else if self.active_is_group() {
            self.ui_prefs.sidebar_unhidden_by_manage = false;
            self.ui_prefs.sidebar_hidden = false;
            self.interaction.focused_pane = FocusedPane::Tree;
            self.sync_focus_out();
        } else if self.active_is_terminal() {
            self.ui_prefs.sidebar_unhidden_by_manage = false;
            self.interaction.focused_pane = FocusedPane::Terminal;
            if self.split.is_split() {
                self.split
                    .align_focus_with_active(Some(&self.thread_store.active_thread_id));
            }
            self.sync_focus_out();
        } else {
            self.ui_prefs.sidebar_unhidden_by_manage = false;
            self.interaction.focused_pane = FocusedPane::Composer;
            if self.split.is_split() {
                self.split
                    .align_focus_with_active(Some(&self.thread_store.active_thread_id));
            }
            self.sync_focus_out();
        }
    }

    pub fn cycle_focus(&mut self) {
        self.focus_next();
    }

    pub fn cycle_focus_reverse(&mut self) {
        self.focus_prev();
    }

    pub fn focus_next(&mut self) {
        self.sync_focus_in();
        self.toggle_composer_tree_focus();
    }

    pub fn next_pane(&mut self) {
        self.focus_next();
    }

    pub fn focus_prev(&mut self) {
        self.sync_focus_in();
        self.toggle_composer_tree_focus();
    }

    pub fn prev_pane(&mut self) {
        self.focus_prev();
    }

    pub fn focus_previous(&mut self) {
        self.focus_prev();
    }

    fn active_root_subtree_bounds(
        ordered: &[OrderedThreadEntry],
        threads: &[ThreadItem],
        active_thread_id: &str,
    ) -> Option<(usize, usize, usize)> {
        let active_pos = ordered
            .iter()
            .position(|e| threads[e.index].id == active_thread_id)?;
        let root_start = (0..=active_pos).rev().find(|&i| ordered[i].depth == 0)?;
        let root_end = (root_start + 1..ordered.len())
            .find(|&i| ordered[i].depth == 0)
            .unwrap_or(ordered.len());
        Some((root_start, root_end, active_pos))
    }

    pub fn cycle_branch_in_active_root(&mut self, forward: bool) {
        let ordered = compute_ordered_thread_entries(
            &self.thread_store.threads,
            &self.thread_store.thread_meta,
        );
        let Some((root_start, root_end, active_pos)) = Self::active_root_subtree_bounds(
            &ordered,
            &self.thread_store.threads,
            &self.thread_store.active_thread_id,
        ) else {
            return;
        };
        let subtree = &ordered[root_start..root_end];
        if subtree.len() <= 1 {
            return;
        }
        let next_pos = step_wrapped(active_pos - root_start, subtree.len(), forward);
        let target_id = self.thread_store.threads[subtree[next_pos].index]
            .id
            .clone();
        let enter_write = self.interaction.focused_pane != FocusedPane::Tree;
        let _ = self.request_activate_thread(&target_id, enter_write);
    }

    pub fn switch_root(&mut self, forward: bool) {
        let ordered = compute_ordered_thread_entries(
            &self.thread_store.threads,
            &self.thread_store.thread_meta,
        );
        let roots: Vec<(usize, String)> = ordered
            .iter()
            .enumerate()
            .filter(|(_, e)| e.depth == 0)
            .map(|(ord_pos, e)| (ord_pos, self.thread_store.threads[e.index].id.clone()))
            .collect();
        if roots.len() <= 1 {
            return;
        }
        let Some((root_start, _, _)) = Self::active_root_subtree_bounds(
            &ordered,
            &self.thread_store.threads,
            &self.thread_store.active_thread_id,
        ) else {
            return;
        };
        let Some(root_idx) = roots.iter().position(|(ord_pos, _)| *ord_pos == root_start) else {
            return;
        };
        let next_root_idx = step_wrapped(root_idx, roots.len(), forward);
        let target_root_id = roots[next_root_idx].1.clone();
        let resolved = self.resolve_activation_target(&target_root_id);
        let enter_write = self.interaction.focused_pane != FocusedPane::Tree;
        let _ = self.request_activate_thread(&resolved, enter_write);
    }

    fn effective_parent_id<'a>(
        &'a self,
        thread_id: &str,
        valid_ids: &HashSet<&str>,
    ) -> Option<&'a str> {
        self.thread_store
            .thread_meta
            .get(thread_id)
            .and_then(|m| m.parent_thread_id.as_deref())
            .filter(|pid| *pid != thread_id && valid_ids.contains(pid))
    }

    fn navigation_anchor_thread_id(&self) -> String {
        if self.interaction.focused_pane == FocusedPane::Tree
            && self.worktree_panel.sidebar_view == SidebarView::Grein
        {
            let (sel_id, _) = self.selected_tree_thread_info();
            if !sel_id.is_empty() && self.thread_store.contains_thread(&sel_id) {
                return sel_id;
            }
        }
        self.thread_store.active_thread_id.clone()
    }

    fn next_sibling_thread_id(&self, forward: bool) -> Option<String> {
        let ordered = compute_ordered_thread_entries(
            &self.thread_store.threads,
            &self.thread_store.thread_meta,
        );
        if ordered.len() <= 1 {
            return None;
        }
        let valid_ids: HashSet<&str> = self
            .thread_store
            .threads
            .iter()
            .map(|t| t.id.as_str())
            .collect();
        let anchor_id = self.navigation_anchor_thread_id();
        if !valid_ids.contains(anchor_id.as_str()) {
            return None;
        }
        let anchor_parent = self.effective_parent_id(&anchor_id, &valid_ids);
        let siblings: Vec<String> = ordered
            .iter()
            .map(|e| self.thread_store.threads[e.index].id.clone())
            .filter(|id| self.effective_parent_id(id, &valid_ids) == anchor_parent)
            .collect();
        if siblings.len() <= 1 {
            return None;
        }
        let pos = siblings.iter().position(|id| id == &anchor_id)?;
        let next_pos = step_wrapped(pos, siblings.len(), forward);
        Some(siblings[next_pos].clone())
    }

    pub fn cycle_sibling_thread(&mut self, forward: bool) -> bool {
        let Some(target_id) = self.next_sibling_thread_id(forward) else {
            return false;
        };
        let resolved = self.resolve_activation_target(&target_id);
        let enter_write = self.interaction.focused_pane != FocusedPane::Tree;
        let _ = self.request_activate_thread(&resolved, enter_write);
        true
    }

    pub fn step_sibling_at_current_depth(&mut self, forward: bool) -> bool {
        let Some(target_id) = self.next_sibling_thread_id(forward) else {
            return false;
        };
        let resolved = self.resolve_activation_target(&target_id);
        let enter_write = self.interaction.focused_pane != FocusedPane::Tree;
        let _ = self.request_activate_thread(&resolved, enter_write);
        true
    }

    pub fn ascend_to_parent_thread(&mut self) -> bool {
        let valid_ids: HashSet<&str> = self
            .thread_store
            .threads
            .iter()
            .map(|t| t.id.as_str())
            .collect();
        let anchor_id = self.navigation_anchor_thread_id();
        if !valid_ids.contains(anchor_id.as_str()) {
            return false;
        }
        let Some(parent_id) = self
            .effective_parent_id(&anchor_id, &valid_ids)
            .map(str::to_string)
        else {
            return false;
        };
        self.thread_store
            .last_visited_child
            .insert(parent_id.clone(), anchor_id);
        let enter_write = self.interaction.focused_pane != FocusedPane::Tree;
        let _ = self.request_activate_thread(&parent_id, enter_write);
        true
    }

    pub fn descend_to_child_thread(&mut self) -> bool {
        let valid_ids: HashSet<&str> = self
            .thread_store
            .threads
            .iter()
            .map(|t| t.id.as_str())
            .collect();
        let anchor_id = self.navigation_anchor_thread_id();
        if !valid_ids.contains(anchor_id.as_str()) {
            return false;
        }
        let ordered = compute_ordered_thread_entries(
            &self.thread_store.threads,
            &self.thread_store.thread_meta,
        );
        let children: Vec<String> = ordered
            .iter()
            .map(|e| self.thread_store.threads[e.index].id.clone())
            .filter(|id| self.effective_parent_id(id, &valid_ids) == Some(anchor_id.as_str()))
            .collect();
        if children.is_empty() {
            return false;
        }
        let target_id = self
            .thread_store
            .last_visited_child
            .get(&anchor_id)
            .filter(|last| children.iter().any(|c| c == *last))
            .cloned()
            .unwrap_or_else(|| children[0].clone());
        let enter_write = self.interaction.focused_pane != FocusedPane::Tree;
        let _ = self.request_activate_thread(&target_id, enter_write);
        true
    }

    pub fn select_root_by_index(&mut self, one_based: usize) -> bool {
        if !(1..=9).contains(&one_based) {
            return false;
        }
        let ordered = compute_ordered_thread_entries(
            &self.thread_store.threads,
            &self.thread_store.thread_meta,
        );
        let target_id = ordered
            .into_iter()
            .filter(|e| e.depth == 0)
            .nth(one_based - 1)
            .map(|e| self.thread_store.threads[e.index].id.clone());
        let Some(id) = target_id else {
            return false;
        };
        let resolved = self.resolve_activation_target(&id);
        let enter_write =
            resolved != id || self.interaction.focused_pane != FocusedPane::Transcript;
        let _ = self.request_activate_thread(&resolved, enter_write);
        true
    }

    pub(super) fn active_pty_is_alt_screen(&self) -> bool {
        self.interaction.focused_pane == FocusedPane::Terminal
            && !self.is_terminal_exited(&self.thread_store.active_thread_id)
            && self
                .thread_store
                .pty_screens
                .get(&self.thread_store.active_thread_id)
                .is_some_and(|s| s.alternate_screen)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine_port::{SubagentSnapshot, SubagentStatus, ThreadMeta};

    fn make_item(id: &str) -> ThreadItem {
        ThreadItem {
            id: id.to_string(),
            title: id.to_string(),
            custom_name: None,
            anchors: Vec::new(),
        }
    }

    #[test]
    fn thread_has_children_and_collapse_all_ignore_orphans_and_collapse_parents() {
        let mut app = App::default();
        app.thread_store.push_thread(make_item("root"));
        app.thread_store.push_thread(make_item("child"));
        app.thread_store.push_thread(make_item("leaf"));
        app.thread_store.push_thread(make_item("solo"));
        app.thread_store.active_thread_id = "leaf".to_string();
        app.thread_store.thread_meta.insert(
            "child".to_string(),
            ThreadMeta {
                thread_id: "child".to_string(),
                parent_thread_id: Some("root".to_string()),
                ..ThreadMeta::default()
            },
        );
        app.thread_store.thread_meta.insert(
            "leaf".to_string(),
            ThreadMeta {
                thread_id: "leaf".to_string(),
                parent_thread_id: Some("child".to_string()),
                ..ThreadMeta::default()
            },
        );
        app.thread_store.thread_meta.insert(
            "deleted-child".to_string(),
            ThreadMeta {
                thread_id: "deleted-child".to_string(),
                parent_thread_id: Some("solo".to_string()),
                ..ThreadMeta::default()
            },
        );
        app.thread_store.thread_subagents.insert(
            "leaf".to_string(),
            vec![SubagentSnapshot {
                id: "sa-1".to_string(),
                role: "worker".to_string(),
                agent_type: "research".to_string(),
                model: None,
                activity: None,
                status: SubagentStatus::Running,
                started_at_ms: 0,
                completed_at_ms: None,
            }],
        );
        crate::runner::rebuild_tree_nodes(&mut app);

        assert!(!app.thread_has_children("solo"));
        assert!(app.thread_has_children("root"));
        assert!(app.thread_has_children("child"));
        assert!(app.thread_has_children("leaf"));

        app.collapse_all_in_tree();
        assert!(app.thread_store.collapsed_threads.contains("root"));
        assert!(app.thread_store.collapsed_threads.contains("child"));
        assert!(app.thread_store.collapsed_threads.contains("leaf"));
        assert!(!app.thread_store.collapsed_threads.contains("solo"));
        assert_eq!(app.selected_tree_thread_info().0, "root");
    }
}
