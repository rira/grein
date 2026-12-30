use std::collections::{HashMap, HashSet};
use std::time::Duration;

use crossterm::event::{KeyEvent, MouseButton, MouseEvent, MouseEventKind};
use grein_core::{ThreadKind, WorktreeDiffStat};
use ratatui::layout::{Position, Rect};

#[allow(unused_imports)]
pub(crate) use crate::features::control_tower::format_tower_permission_preview;
use crate::features::control_tower::{
    apply_tower_layout, expire_selection_grace, handle_tower_key_with_intent,
    handle_tower_press_with_intent, sync_tower_selection, TowerControlIntent,
};
pub use crate::features::control_tower::{
    ArmedProtectedApproval, ControlTowerState, TOWER_APPROVAL_GRACE,
};
use crate::features::{FeatureId, HostEffect};
use crate::stage_views::StageViewId;
use crate::ui::tree::TreeNode;

use super::render_cache::StatusNoticeKind;
use super::tower_rows::{
    build_tower_snapshot_with_recency, TowerFilter, TowerHitRow, TowerPendingPermissionPreview,
    TowerPhaseTone, TowerProjectionInput, TowerRow, TowerScope, TowerSnapshot,
    DEFAULT_TOWER_RECENT_WINDOW_MS,
};

use super::types::{App, AppAction, FocusedPane, SidebarView};

impl App {
    pub fn is_control_tower_visible(&self) -> bool {
        self.interaction.control_tower.is_some() && !self.is_worktree_diff_preview()
    }

    pub fn is_focused_control_tower_active(&self) -> bool {
        self.is_control_tower_visible()
    }

    pub fn control_tower_modal_rect(&self) -> Option<Rect> {
        self.is_control_tower_visible()
            .then_some(self.interaction.last_frame_area)
            .flatten()
            .map(crate::render::tower_pane::compute_tower_modal_rect)
    }

    pub fn touch_thread_activity_at(&mut self, thread_id: &str, now_ms: u64) {
        if thread_id.is_empty() {
            return;
        }
        let entry = self
            .interaction
            .thread_last_activity_ms
            .entry(thread_id.to_string())
            .or_insert(0);
        if now_ms >= *entry {
            *entry = now_ms;
        }
    }

    pub fn touch_thread_activity(&mut self, thread_id: &str) {
        self.touch_thread_activity_at(thread_id, crate::status::now_epoch_ms());
    }

    pub fn reset_control_tower_state(&mut self) {
        self.interaction.control_tower = None;
    }

    pub fn expire_tower_selection_grace_for_test(&mut self) {
        if let Some(ref mut tower) = self.interaction.control_tower {
            expire_selection_grace(tower);
        }
    }

    pub fn open_control_tower(&mut self, scope: TowerScope) {
        if !self
            .interaction
            .stage_views
            .is_enabled(StageViewId::ControlTower)
        {
            self.set_typed_notice(
                StatusNoticeKind::Warning,
                "Control Tower is disabled in stage view settings",
                None,
            );
            return;
        }

        self.close_all_right_pane_previews();
        self.clear_pane_selection();
        self.worktree_panel.sidebar_view = SidebarView::Grein;

        let mut tower = ControlTowerState::new(scope);
        tower.ensure_selected_visible = true;
        self.interaction.control_tower = Some(tower);
        self.sync_control_tower_selection();

        self.sync_focus_out();
        self.pending_actions
            .push_back(AppAction::FetchWorktreeDiffStats { thread_ids: None });
        self.pending_actions.push_back(AppAction::FetchInboxItems);
    }

    pub fn toggle_control_tower(&mut self) {
        if self.is_control_tower_visible() {
            self.exit_control_tower();
            self.sync_focus_out();
        } else {
            self.open_control_tower(TowerScope::Workspace);
        }
    }

    pub fn execute_tower_command(&mut self, rest: &str, _from_palette: bool) {
        let trimmed = rest.trim().to_ascii_lowercase();
        match trimmed.as_str() {
            "" => self.toggle_control_tower(),
            "close" | "off" | "exit" => {
                if self.is_control_tower_visible() {
                    self.exit_control_tower();
                    self.sync_focus_out();
                }
            }
            "all" => self.open_or_reconfigure_tower(TowerScope::Workspace, TowerFilter::All),
            "recent" => self.open_or_reconfigure_tower(TowerScope::Workspace, TowerFilter::Recent),
            "attention" => {
                self.open_or_reconfigure_tower(TowerScope::Workspace, TowerFilter::Attention)
            }
            "busy" | "active" => {
                self.open_or_reconfigure_tower(TowerScope::Workspace, TowerFilter::Active)
            }
            "inbox" => self.open_or_reconfigure_tower(TowerScope::Workspace, TowerFilter::Inbox),
            "group" => {
                if let Some(group_id) = self.resolve_tower_group_scope_id(None) {
                    self.open_or_reconfigure_tower(TowerScope::Group(group_id), TowerFilter::All);
                } else {
                    self.set_persistent_notice("No parent group found for active thread");
                }
            }
            _ => {
                self.set_persistent_notice(
                    "Usage: :tower [recent|all|attention|busy|inbox|group|close]",
                );
            }
        }
    }

    fn open_or_reconfigure_tower(&mut self, scope: TowerScope, filter: TowerFilter) {
        if !self
            .interaction
            .stage_views
            .is_enabled(StageViewId::ControlTower)
        {
            self.set_typed_notice(
                StatusNoticeKind::Warning,
                "Control Tower is disabled in stage view settings",
                None,
            );
            return;
        }
        if !self.is_control_tower_visible() {
            self.open_control_tower(scope);
        } else if let Some(ref mut tower) = self.interaction.control_tower {
            tower.scope = scope;
        }
        if let Some(ref mut tower) = self.interaction.control_tower {
            tower.filter = filter;
            tower.armed_protected_approval = None;
            tower.ensure_selected_visible = true;
            tower.scroll_y = 0;
        }
        self.sync_control_tower_selection();
        self.sync_focus_out();
    }

    pub fn exit_control_tower(&mut self) {
        if self.interaction.control_tower.take().is_none() {
            return;
        }
        self.finish_stage_view_exit();
    }

    pub fn scroll_control_tower_up(&mut self, lines: usize) {
        if let Some(ref mut tower) = self.interaction.control_tower {
            tower.scroll_up(lines);
        }
    }

    pub fn scroll_control_tower_down(&mut self, lines: usize) {
        if let Some(ref mut tower) = self.interaction.control_tower {
            tower.scroll_down(lines);
        }
    }

    pub fn apply_control_tower_layout(
        &mut self,
        max_scroll: Option<usize>,
        scroll_y: usize,
        hit_map: Vec<TowerHitRow>,
    ) {
        if let Some(ref mut tower) = self.interaction.control_tower {
            apply_tower_layout(tower, max_scroll, scroll_y, hit_map);
        }
    }

    fn resolved_profile_override(&self, thread_id: &str) -> (Option<String>, Option<String>, bool) {
        let profile_id = self.effective_thread_profile(thread_id);
        let root_id = self.root_thread_id_for(thread_id);
        let has_explicit_badge = [thread_id, root_id.as_str()].into_iter().any(|id| {
            self.thread_store
                .thread_meta
                .get(id)
                .and_then(|m| m.profile_badge.as_deref())
                .is_some_and(|s| !s.trim().is_empty())
        });
        let (badge, tone, prompt) = self.profile_display_meta(thread_id, &profile_id);
        let resolved_badge = (!(profile_id == "default" && !has_explicit_badge)
            && !badge.trim().is_empty())
        .then_some(badge);
        let resolved_tone = resolved_badge.as_ref().and(tone);
        (resolved_badge, resolved_tone, prompt)
    }

    pub fn build_current_tower_snapshot(
        &self,
        scope: &TowerScope,
        filter: TowerFilter,
    ) -> TowerSnapshot {
        let mut live_phases = HashMap::new();
        let mut profile_overrides = HashMap::new();
        for thread in &self.thread_store.threads {
            if !self.is_group_thread(&thread.id) {
                live_phases.insert(
                    thread.id.clone(),
                    crate::render::live_phase::resolve_live_thread_phase(self, &thread.id),
                );
                profile_overrides.insert(
                    thread.id.clone(),
                    self.resolved_profile_override(&thread.id),
                );
            }
        }

        let thread_queued_turns: HashMap<String, usize> = self
            .thread_store
            .thread_queued_turns
            .iter()
            .map(|(tid, queue)| (tid.clone(), queue.len()))
            .collect();

        let mut pending_permissions = HashMap::new();
        for (perm, _meta) in self.modals.all_pending_permissions() {
            let Some(ref tid) = perm.thread_id else {
                continue;
            };
            pending_permissions.entry(tid.clone()).or_insert_with(|| {
                TowerPendingPermissionPreview {
                    request_id: perm.request_id.clone(),
                    tool_name: perm.tool_name.clone(),
                    command_preview: format_tower_permission_preview(
                        &perm.description,
                        perm.tool_name.as_deref(),
                    ),
                    option_count: perm.options.len(),
                }
            });
        }

        let pinned_threads: HashSet<String> = self.split.pinned.iter().cloned().collect();
        let unread_attention_or_dirty: HashSet<String> =
            self.dopamine.unread_badges.keys().cloned().collect();

        let input = TowerProjectionInput {
            threads: &self.thread_store.threads,
            thread_meta: &self.thread_store.thread_meta,
            thread_statuses: &self.thread_store.thread_statuses,
            live_phases: &live_phases,
            thread_subagents: &self.thread_store.thread_subagents,
            thread_queued_turns: &thread_queued_turns,
            thread_queue_paused: &self.thread_store.thread_queue_paused,
            thread_billed_tokens: &self.thread_store.thread_billed_tokens,
            thread_context_usage: &self.thread_store.thread_context_usage,
            thread_agent_meta: &self.thread_store.thread_agent_meta,
            pending_permissions: &pending_permissions,
            pinned_threads: &pinned_threads,
            active_thread_id: &self.thread_store.active_thread_id,
            unread_attention_or_dirty: &unread_attention_or_dirty,
            profile_overrides: &profile_overrides,
            inbox_items: &self.interaction.inbox_items,
        };

        build_tower_snapshot_with_recency(
            &input,
            scope,
            filter,
            &self.interaction.thread_last_activity_ms,
            crate::status::now_epoch_ms(),
            DEFAULT_TOWER_RECENT_WINDOW_MS,
        )
    }

    pub fn sync_control_tower_selection(&mut self) -> Option<TowerSnapshot> {
        let (scope, filter) = {
            let tower = self.interaction.control_tower.as_ref()?;
            (tower.scope.clone(), tower.filter)
        };
        let snapshot = self.build_current_tower_snapshot(&scope, filter);
        if let Some(ref mut tower) = self.interaction.control_tower {
            sync_tower_selection(tower, &snapshot);
        }
        Some(snapshot)
    }

    pub fn apply_worktree_diff_stats(&mut self, stats: Vec<WorktreeDiffStat>) {
        for stat in stats {
            if let Some(meta) = self.thread_store.thread_meta.get_mut(&stat.thread_id) {
                meta.git_branch = stat.branch;
                meta.git_dirty = if stat.files_changed > 0 {
                    stat.files_changed
                } else if stat.dirty {
                    1
                } else {
                    0
                };
                meta.git_added = stat.insertions;
                meta.git_deleted = stat.deletions;
            }
        }
    }

    fn resolve_tower_group_scope_id(&self, selected_thread_id: Option<&str>) -> Option<String> {
        let candidate = selected_thread_id
            .filter(|s| !s.is_empty())
            .or_else(|| {
                if self.interaction.focused_pane == FocusedPane::Tree {
                    self.thread_store
                        .tree
                        .selected_index()
                        .and_then(|idx| self.thread_store.tree.nodes.get(idx))
                        .and_then(|node| match node {
                            TreeNode::Thread(t) => Some(t.id.as_str()),
                            TreeNode::Subagent {
                                parent_thread_id, ..
                            } => Some(parent_thread_id.as_str()),
                            _ => None,
                        })
                } else {
                    None
                }
            })
            .unwrap_or(self.thread_store.active_thread_id.as_str());

        if candidate.is_empty() {
            return None;
        }
        if self.is_group_thread(candidate) {
            return Some(candidate.to_string());
        }
        let mut cur = candidate.to_string();
        for _ in 0..32 {
            let Some(parent) = self
                .thread_store
                .thread_meta
                .get(&cur)
                .and_then(|m| m.parent_thread_id.as_deref())
                .map(str::trim)
                .filter(|p| !p.is_empty() && *p != cur)
            else {
                break;
            };
            if self
                .thread_store
                .thread_meta
                .get(parent)
                .is_some_and(|m| m.kind == ThreadKind::Group)
            {
                return Some(parent.to_string());
            }
            cur = parent.to_string();
        }
        None
    }

    pub(super) fn jump_to_tower_thread(&mut self, thread_id: &str) {
        if thread_id.is_empty() || !self.thread_store.threads.iter().any(|t| t.id == thread_id) {
            return;
        }
        let was_same = thread_id == self.thread_store.active_thread_id;
        let activated = self.request_activate_thread(thread_id, true);
        if activated && was_same {
            self.exit_control_tower();
            self.interaction.focused_pane = if self.is_group_thread(thread_id) {
                FocusedPane::Tree
            } else if self.is_terminal_thread(thread_id) {
                FocusedPane::Terminal
            } else {
                FocusedPane::Composer
            };
            self.sync_focus_out();
        }
    }

    fn open_worktree_diff_for_tower_row(&mut self, thread_id: &str) {
        let filter_hint = self
            .thread_store
            .thread_meta
            .get(thread_id)
            .and_then(|m| m.git_branch.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let was_same = thread_id == self.thread_store.active_thread_id;
        if !self.request_activate_thread(thread_id, false) {
            return;
        }
        if was_same {
            self.exit_control_tower();
        }
        if self.unfold_ancestors_for(thread_id)
            || !self
                .thread_store
                .tree
                .nodes
                .iter()
                .any(|n| matches!(n, TreeNode::Thread(t) if t.id == thread_id))
        {
            super::tree_order::rebuild_tree_nodes(self);
        }
        self.select_active_thread_in_tree();
        self.open_worktrees_sidebar_view(filter_hint);
        if let Some(cwd) = self
            .thread_store
            .thread_meta
            .get(thread_id)
            .and_then(|m| m.cwd.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
        {
            self.worktree_panel.worktree_diff_path = Some(cwd.clone());
            self.worktree_panel.worktree_diff_in_flight = Some(cwd.clone());
            self.pending_actions
                .push_back(AppAction::FetchWorktreeDiff { path: cwd });
        }
    }

    fn cancel_tower_row_turn(&mut self, row: TowerRow) {
        if self.is_terminal_thread(&row.thread_id) || self.is_group_thread(&row.thread_id) {
            return;
        }
        let tid = row.thread_id;
        let is_busy = self.is_thread_busy(&tid)
            || matches!(
                row.phase_tone,
                TowerPhaseTone::Active | TowerPhaseTone::Attention
            );
        let has_queued = self
            .thread_store
            .thread_queued_turns
            .get(&tid)
            .is_some_and(|q| !q.is_empty());
        let preview = if is_busy {
            let text = self
                .active_turn_preview(&tid, 32)
                .unwrap_or_else(|| "active turn".to_string());
            self.thread_store
                .cancelling_threads
                .insert(tid.clone(), text.clone());
            Some(text)
        } else if has_queued {
            Some("queued turns".to_string())
        } else {
            None
        };
        if let Some(preview) = preview {
            let scope = if self.split.is_split() && self.split.slot_for_thread(&tid).is_some() {
                self.format_cancel_scope(&tid)
            } else {
                self.display_title_for(&tid, &tid)
            };
            self.set_typed_notice(
                StatusNoticeKind::Warning,
                format!("Cancelling [{scope}]: \"{preview}\""),
                Some(Duration::from_secs(10)),
            );
        }
        if has_queued {
            self.thread_store.thread_queue_paused.insert(tid.clone());
        }
        self.pending_actions
            .push_back(AppAction::CancelTurn { thread_id: tid });
    }

    fn apply_tower_intent(&mut self, intent: TowerControlIntent) {
        match intent {
            TowerControlIntent::None => {}
            TowerControlIntent::JumpToThread(thread_id) => {
                self.jump_to_tower_thread(&thread_id);
            }
            TowerControlIntent::OpenTrace(thread_id) => {
                if self.is_terminal_thread(&thread_id) || self.is_group_thread(&thread_id) {
                    self.set_persistent_notice(
                        "Execution trace is only available for agent threads",
                    );
                } else {
                    self.reset_control_tower_state();
                    self.open_trace_inspector(&thread_id);
                }
            }
            TowerControlIntent::OpenWorktreeDiff(thread_id) => {
                self.open_worktree_diff_for_tower_row(&thread_id);
            }
            TowerControlIntent::TogglePin(thread_id) => {
                self.toggle_pin_for_thread(&thread_id);
                self.sync_focus_out();
            }
            TowerControlIntent::CancelTurn(row) => {
                self.cancel_tower_row_turn(*row);
            }
            TowerControlIntent::FilterChanged | TowerControlIntent::ScopeChanged => {
                self.sync_control_tower_selection();
            }
            TowerControlIntent::RequestGroupScope { selected_thread_id } => {
                if let Some(group_id) =
                    self.resolve_tower_group_scope_id(selected_thread_id.as_deref())
                {
                    if let Some(ref mut tower) = self.interaction.control_tower {
                        tower.scope = TowerScope::Group(group_id);
                        tower.armed_protected_approval = None;
                        tower.ensure_selected_visible = true;
                        tower.scroll_y = 0;
                    }
                    self.sync_control_tower_selection();
                } else {
                    self.set_typed_notice(
                        StatusNoticeKind::Info,
                        "No parent group for selected thread",
                        None,
                    );
                }
            }
            TowerControlIntent::OpenInboxTarget(item_id) => {
                self.open_inbox_item_target(&item_id);
            }
            TowerControlIntent::AckInboxItem(item_id) => {
                self.advance_tower_selection_after_inbox_action(&item_id);
                self.pending_actions
                    .push_back(AppAction::AckInboxItem { id: item_id });
            }
            TowerControlIntent::DismissInboxItem(item_id) => {
                self.advance_tower_selection_after_inbox_action(&item_id);
                self.pending_actions
                    .push_back(AppAction::DismissInboxItem { id: item_id });
            }
            TowerControlIntent::JumpToInboxItem(item_id) => {
                self.jump_to_inbox_item(&item_id);
            }
            TowerControlIntent::ResolvePermission {
                request_id,
                thread_id: _,
                mode,
            } => {
                if self.resolve_permission_by_request_id(&request_id, mode) {
                    if let Some(ref mut tower) = self.interaction.control_tower {
                        tower.armed_protected_approval = None;
                    }
                    self.clear_status_notice();
                    self.sync_control_tower_selection();
                }
            }
        }
    }

    pub(super) fn handle_key_control_tower(&mut self, key: KeyEvent) -> bool {
        let Some(mut tower) = self.interaction.control_tower.take() else {
            return false;
        };
        let snapshot = self.build_current_tower_snapshot(&tower.scope, tower.filter);
        let dispatch = {
            let host = self.host_view();
            handle_tower_key_with_intent(&mut tower, &snapshot, key, &host)
        };
        self.interaction.control_tower = Some(tower);
        self.apply_tower_intent(dispatch.intent);
        self.apply_host_effects_for(Some(FeatureId::ControlTower), dispatch.outcome.effects);
        dispatch.outcome.handled
    }

    pub(super) fn handle_control_tower_modal_mouse(&mut self, mouse: MouseEvent) -> Option<bool> {
        if !self.is_control_tower_visible() || self.has_active_modal() || self.is_palette_active() {
            return None;
        }
        let pos = Position::new(mouse.column, mouse.row);
        match mouse.kind {
            MouseEventKind::ScrollUp => {
                self.scroll_control_tower_up(3);
                Some(true)
            }
            MouseEventKind::ScrollDown => {
                self.scroll_control_tower_down(3);
                Some(true)
            }
            MouseEventKind::Down(MouseButton::Left) => {
                let inside = match self.control_tower_modal_rect() {
                    Some(rect) => rect.contains(pos),
                    None => true,
                };
                if inside {
                    Some(self.handle_control_tower_press(pos))
                } else {
                    self.exit_control_tower();
                    Some(true)
                }
            }
            _ => Some(true),
        }
    }

    pub(super) fn handle_control_tower_press(&mut self, pos: Position) -> bool {
        let Some(mut tower) = self.interaction.control_tower.take() else {
            self.clear_pane_selection();
            return false;
        };
        let snapshot = self.build_current_tower_snapshot(&tower.scope, tower.filter);
        let dispatch = handle_tower_press_with_intent(&mut tower, &snapshot, pos);
        let missed = dispatch
            .outcome
            .effects
            .iter()
            .any(|effect| matches!(effect, HostEffect::ClearPaneSelection));
        self.interaction.control_tower = Some(tower);
        self.apply_tower_intent(dispatch.intent);
        self.apply_host_effects_for(Some(FeatureId::ControlTower), dispatch.outcome.effects);
        if missed {
            self.is_control_tower_visible()
        } else {
            true
        }
    }
}
