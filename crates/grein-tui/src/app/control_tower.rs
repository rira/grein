use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use grein_core::{ThreadKind, WorktreeDiffStat};
use ratatui::layout::Position;

use crate::stage_views::StageViewId;
use crate::ui::tree::TreeNode;

use super::render_cache::StatusNoticeKind;
use super::tower_rows::{
    build_tower_snapshot, TowerFilter, TowerHitRow, TowerPendingPermissionPreview,
    TowerPermissionMode, TowerPhaseTone, TowerProjectionInput, TowerRow, TowerScope,
    TowerSnapshot,
};
use super::types::{App, AppAction, FocusedPane, SidebarView};

pub const TOWER_APPROVAL_GRACE: Duration = Duration::from_millis(300);
const TOWER_DOUBLE_CLICK_WINDOW: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArmedProtectedApproval {
    pub request_id: String,
    pub thread_id: String,
    pub mode: TowerPermissionMode,
    pub profile_badge: Option<String>,
    pub tool_name: Option<String>,
    pub armed_at: Instant,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlTowerState {
    pub scope: TowerScope,
    pub filter: TowerFilter,
    pub selected_row: usize,
    pub selected_thread_id: Option<String>,
    pub selected_at: Instant,
    pub armed_protected_approval: Option<ArmedProtectedApproval>,
    pub scroll_y: usize,
    pub max_scroll: usize,
    pub ensure_selected_visible: bool,
    pub hit_map: Vec<TowerHitRow>,
    pub last_clicked_row: Option<(String, Instant)>,
}

impl ControlTowerState {
    pub fn new(scope: TowerScope) -> Self {
        Self {
            scope,
            filter: TowerFilter::All,
            selected_row: 0,
            selected_thread_id: None,
            selected_at: Instant::now(),
            armed_protected_approval: None,
            scroll_y: 0,
            max_scroll: 0,
            ensure_selected_visible: true,
            hit_map: Vec::new(),
            last_clicked_row: None,
        }
    }

    pub fn scroll_up(&mut self, lines: usize) {
        self.scroll_y = self.scroll_y.saturating_sub(lines);
        self.ensure_selected_visible = false;
    }

    pub fn scroll_down(&mut self, lines: usize) {
        self.scroll_y = self.scroll_y.saturating_add(lines).min(self.max_scroll);
        self.ensure_selected_visible = false;
    }
}

pub(crate) fn format_tower_permission_preview(
    description: &str,
    tool_name: Option<&str>,
) -> String {
    let mut text = description.trim();
    if let Some(tool) = tool_name.map(str::trim).filter(|t| !t.is_empty()) {
        if text.len() > tool.len()
            && text.is_char_boundary(tool.len())
            && text[..tool.len()].eq_ignore_ascii_case(tool)
        {
            let after = &text[tool.len()..];
            if let Some(rest) = after.strip_prefix(':').or_else(|| after.strip_prefix(' ')) {
                text = rest.trim_start();
            }
        }
    }
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

impl App {
    pub fn is_control_tower_visible(&self) -> bool {
        self.interaction.control_tower.is_some() && !self.is_worktree_diff_preview()
    }

    pub fn is_focused_control_tower_active(&self) -> bool {
        self.is_control_tower_visible()
            && (!self.split.is_split() || self.split.is_stage_focused())
    }

    pub fn reset_control_tower_state(&mut self) {
        self.interaction.control_tower = None;
    }

    pub fn expire_tower_selection_grace_for_test(&mut self) {
        if let Some(ref mut tower) = self.interaction.control_tower {
            tower.selected_at =
                Instant::now() - TOWER_APPROVAL_GRACE - Duration::from_millis(50);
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

        self.clear_inspected_subagent();
        self.reset_trace_inspector_state();
        self.reset_race_scorecard_state();
        self.clear_pane_selection();
        self.worktree_panel.sidebar_view = SidebarView::Grein;

        let mut tower = ControlTowerState::new(scope);
        tower.ensure_selected_visible = true;
        self.interaction.control_tower = Some(tower);
        self.sync_control_tower_selection();

        if self.split.is_split() {
            let stage_slot = self.split.stage_slot_id();
            let _ = self.split.focus_slot(stage_slot);
            self.interaction.focused_pane = FocusedPane::Transcript;
        } else {
            self.interaction.focused_pane = FocusedPane::Transcript;
        }

        self.sync_focus_out();
        self.pending_actions
            .push_back(AppAction::FetchWorktreeDiffStats { thread_ids: None });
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
            "attention" => {
                self.open_or_reconfigure_tower(TowerScope::Workspace, TowerFilter::Attention)
            }
            "busy" | "active" => {
                self.open_or_reconfigure_tower(TowerScope::Workspace, TowerFilter::Active)
            }
            "group" => {
                if let Some(group_id) = self.resolve_tower_group_scope_id(None) {
                    self.open_or_reconfigure_tower(TowerScope::Group(group_id), TowerFilter::All);
                } else {
                    self.set_persistent_notice("No parent group found for active thread");
                }
            }
            _ => {
                self.set_persistent_notice("Usage: :tower [all|attention|busy|group|close]");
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

    fn restore_focus_for_tower_exit(&mut self) -> FocusedPane {
        if self.active_is_group() {
            self.ui_prefs.sidebar_hidden = false;
            FocusedPane::Tree
        } else if self.active_is_terminal() {
            FocusedPane::Terminal
        } else {
            FocusedPane::Composer
        }
    }

    pub fn exit_control_tower(&mut self) {
        if self.interaction.control_tower.take().is_none() {
            return;
        }
        self.clear_pane_selection();

        if self.split.is_split() {
            let stage_slot = self.split.stage_slot_id();
            if self.split.is_stage_focused() {
                let active_id = self.thread_store.active_thread_id.clone();
                let target_slot = self
                    .split
                    .active_stage
                    .as_deref()
                    .filter(|&sid| sid == active_id && !self.is_group_thread(sid))
                    .map(|_| stage_slot)
                    .or_else(|| self.split.pinned_slot_for_thread(&active_id))
                    .or_else(|| {
                        self.split
                            .last_focused_pane
                            .filter(|&s| s != stage_slot && s.index() < self.split.pane_count())
                    })
                    .or_else(|| {
                        (0..self.split.pane_count())
                            .filter_map(crate::split::SlotId::from_index)
                            .find(|&s| s != stage_slot)
                    });
                if let Some(slot) = target_slot {
                    let _ = self.split.focus_slot(slot);
                    if let Some(tid) = self.split.thread_at_slot(slot.index()).map(str::to_string) {
                        if tid != self.thread_store.active_thread_id
                            && self.thread_store.threads.iter().any(|t| t.id == tid)
                        {
                            self.switch_thread(tid);
                        }
                    }
                }
            }
            if self.interaction.focused_pane == FocusedPane::Transcript {
                self.interaction.focused_pane = self.restore_focus_for_tower_exit();
            }
        } else if matches!(
            self.interaction.focused_pane,
            FocusedPane::Transcript | FocusedPane::Composer | FocusedPane::Terminal
        ) {
            self.interaction.focused_pane = self.restore_focus_for_tower_exit();
        }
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
        let Some(max_scroll) = max_scroll else {
            return;
        };
        let Some(ref mut tower) = self.interaction.control_tower else {
            return;
        };
        tower.max_scroll = max_scroll;
        tower.scroll_y = scroll_y.min(max_scroll);
        tower.hit_map = hit_map;
        tower.ensure_selected_visible = false;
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
                profile_overrides.insert(thread.id.clone(), self.resolved_profile_override(&thread.id));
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
            pending_permissions
                .entry(tid.clone())
                .or_insert_with(|| TowerPendingPermissionPreview {
                    request_id: perm.request_id.clone(),
                    tool_name: perm.tool_name.clone(),
                    command_preview: format_tower_permission_preview(
                        &perm.description,
                        perm.tool_name.as_deref(),
                    ),
                    option_count: perm.options.len(),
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
        };

        build_tower_snapshot(&input, scope, filter)
    }

    pub fn sync_control_tower_selection(&mut self) -> Option<TowerSnapshot> {
        let (scope, filter, prev_tid, prev_row) = {
            let tower = self.interaction.control_tower.as_ref()?;
            (
                tower.scope.clone(),
                tower.filter,
                tower.selected_thread_id.clone(),
                tower.selected_row,
            )
        };
        let snapshot = self.build_current_tower_snapshot(&scope, filter);
        let Some(ref mut tower) = self.interaction.control_tower else {
            return Some(snapshot);
        };

        if snapshot.rows.is_empty() {
            tower.selected_row = 0;
            tower.selected_thread_id = None;
            tower.armed_protected_approval = None;
            return Some(snapshot);
        }

        let matched_idx = prev_tid
            .as_deref()
            .and_then(|tid| snapshot.rows.iter().position(|r| r.thread_id == tid));
        let new_idx = matched_idx.unwrap_or_else(|| prev_row.min(snapshot.rows.len() - 1));
        let new_tid = snapshot.rows[new_idx].thread_id.clone();
        let changed = prev_tid.as_deref() != Some(new_tid.as_str());

        tower.selected_row = new_idx;
        tower.selected_thread_id = Some(new_tid);
        if changed {
            tower.selected_at = Instant::now();
            tower.armed_protected_approval = None;
        } else if let Some(ref armed) = tower.armed_protected_approval {
            let still_matches = snapshot.rows[new_idx]
                .pending_permission
                .as_ref()
                .is_some_and(|p| p.request_id == armed.request_id);
            if !still_matches {
                tower.armed_protected_approval = None;
            }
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

    fn current_selected_tower_row(&mut self) -> Option<TowerRow> {
        let snapshot = self.sync_control_tower_selection()?;
        let idx = self.interaction.control_tower.as_ref()?.selected_row;
        snapshot.rows.get(idx).cloned()
    }

    fn move_tower_selection(&mut self, target_idx: usize) {
        let (scope, filter) = match self.interaction.control_tower.as_ref() {
            Some(tower) => (tower.scope.clone(), tower.filter),
            None => return,
        };
        let snapshot = self.build_current_tower_snapshot(&scope, filter);
        let Some(ref mut tower) = self.interaction.control_tower else {
            return;
        };
        if snapshot.rows.is_empty() {
            tower.selected_row = 0;
            tower.selected_thread_id = None;
            tower.armed_protected_approval = None;
            return;
        }
        let clamped = target_idx.min(snapshot.rows.len() - 1);
        let new_tid = snapshot.rows[clamped].thread_id.clone();
        let changed = tower.selected_thread_id.as_deref() != Some(new_tid.as_str());
        tower.selected_row = clamped;
        tower.selected_thread_id = Some(new_tid);
        tower.ensure_selected_visible = true;
        if changed {
            tower.selected_at = Instant::now();
            tower.armed_protected_approval = None;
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

    fn jump_to_tower_thread(&mut self, thread_id: &str) {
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
            crate::runner::rebuild_tree_nodes(self);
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

    fn handle_tower_permission_key(&mut self, mode: TowerPermissionMode) {
        let Some(row) = self.current_selected_tower_row() else {
            return;
        };
        let Some(perm) = row.pending_permission else {
            return;
        };

        let in_grace = self
            .interaction
            .control_tower
            .as_ref()
            .is_some_and(|t| t.selected_at.elapsed() < TOWER_APPROVAL_GRACE);
        if in_grace {
            let notice = if mode == TowerPermissionMode::Deny {
                "Hold a moment before denying background permission"
            } else {
                "Hold a moment before approving background permission"
            };
            self.set_typed_notice(StatusNoticeKind::Warning, notice, None);
            return;
        }

        if mode == TowerPermissionMode::Deny {
            if self.resolve_permission_by_request_id(&perm.request_id, TowerPermissionMode::Deny) {
                if let Some(ref mut tower) = self.interaction.control_tower {
                    tower.armed_protected_approval = None;
                }
                self.clear_status_notice();
                self.sync_control_tower_selection();
            }
            return;
        }

        if row.profile_prompt_on_enter {
            let already_armed = self
                .interaction
                .control_tower
                .as_ref()
                .and_then(|t| t.armed_protected_approval.as_ref())
                .is_some_and(|armed| armed.request_id == perm.request_id && armed.mode == mode);
            if !already_armed {
                let label = row
                    .profile_badge
                    .as_deref()
                    .filter(|b| !b.is_empty())
                    .unwrap_or("protected")
                    .to_string();
                if let Some(ref mut tower) = self.interaction.control_tower {
                    tower.armed_protected_approval = Some(ArmedProtectedApproval {
                        request_id: perm.request_id,
                        thread_id: row.thread_id,
                        mode,
                        profile_badge: row.profile_badge,
                        tool_name: perm.tool_name,
                        armed_at: Instant::now(),
                    });
                }
                self.set_typed_notice(
                    StatusNoticeKind::Warning,
                    format!("Armed [{label}] approval — press again to confirm or Esc to disarm"),
                    None,
                );
                return;
            }
        }

        if self.resolve_permission_by_request_id(&perm.request_id, mode) {
            if let Some(ref mut tower) = self.interaction.control_tower {
                tower.armed_protected_approval = None;
            }
            self.clear_status_notice();
            self.sync_control_tower_selection();
        }
    }

    fn cancel_tower_row_turn(&mut self, row: TowerRow) {
        if self.is_terminal_thread(&row.thread_id) || self.is_group_thread(&row.thread_id) {
            return;
        }
        let tid = row.thread_id;
        let is_busy = self.is_thread_busy(&tid)
            || matches!(row.phase_tone, TowerPhaseTone::Active | TowerPhaseTone::Attention);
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

    pub(super) fn handle_key_control_tower(&mut self, key: KeyEvent) -> bool {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        let no_ctrl_alt = !ctrl && !alt;

        if self.interaction.control_tower.is_none() {
            return false;
        }

        if key.code == KeyCode::Esc && no_ctrl_alt {
            let was_armed = self
                .interaction
                .control_tower
                .as_mut()
                .is_some_and(|t| t.armed_protected_approval.take().is_some());
            if was_armed {
                self.set_typed_notice(StatusNoticeKind::Info, "Approval disarmed", None);
            } else if self.interaction.pane_selection.is_some() {
                self.clear_pane_selection();
            } else {
                self.exit_control_tower();
            }
            self.sync_focus_out();
            return true;
        }

        if (key.code == KeyCode::Char('q') || key.code == KeyCode::Char('c'))
            && no_ctrl_alt
            && !shift
        {
            self.exit_control_tower();
            self.sync_focus_out();
            return true;
        }

        match (key.code, ctrl, alt, shift) {
            (KeyCode::PageUp, false, false, false)
            | (KeyCode::Char('u' | 'U'), true, false, _) => {
                let step = self.half_page_scroll_lines();
                self.scroll_control_tower_up(step);
                self.sync_focus_out();
                true
            }
            (KeyCode::PageDown, false, false, false)
            | (KeyCode::Char('d' | 'D'), true, false, _) => {
                let step = self.half_page_scroll_lines();
                self.scroll_control_tower_down(step);
                self.sync_focus_out();
                true
            }
            (KeyCode::Char('b' | 'B'), true, false, _) => {
                let step = self.full_page_scroll_lines();
                self.scroll_control_tower_up(step);
                self.sync_focus_out();
                true
            }
            (KeyCode::Char('f' | 'F'), true, false, _) => {
                let step = self.full_page_scroll_lines();
                self.scroll_control_tower_down(step);
                self.sync_focus_out();
                true
            }
            (KeyCode::Up, false, false, false) | (KeyCode::Char('k'), false, false, false) => {
                let cur = self
                    .sync_control_tower_selection()
                    .and(self.interaction.control_tower.as_ref())
                    .map_or(0, |t| t.selected_row);
                self.move_tower_selection(cur.saturating_sub(1));
                self.sync_focus_out();
                true
            }
            (KeyCode::Down, false, false, false) | (KeyCode::Char('j'), false, false, false) => {
                let snapshot = self.sync_control_tower_selection();
                let max_idx = snapshot.map_or(0, |s| s.rows.len().saturating_sub(1));
                let cur = self
                    .interaction
                    .control_tower
                    .as_ref()
                    .map_or(0, |t| t.selected_row);
                self.move_tower_selection(cur.saturating_add(1).min(max_idx));
                self.sync_focus_out();
                true
            }
            (KeyCode::Home, false, false, false) => {
                self.move_tower_selection(0);
                self.sync_focus_out();
                true
            }
            (KeyCode::End, false, false, false) => {
                if let Some(snapshot) = self.sync_control_tower_selection() {
                    if !snapshot.rows.is_empty() {
                        self.move_tower_selection(snapshot.rows.len() - 1);
                    }
                }
                self.sync_focus_out();
                true
            }
            (KeyCode::Enter, false, false, false) => {
                if let Some(row) = self.current_selected_tower_row() {
                    self.jump_to_tower_thread(&row.thread_id);
                }
                true
            }
            (KeyCode::Char('y'), false, false, false) => {
                self.handle_tower_permission_key(TowerPermissionMode::AllowOnce);
                self.sync_focus_out();
                true
            }
            (KeyCode::Char('a') | KeyCode::Char('s'), false, false, false) => {
                self.handle_tower_permission_key(TowerPermissionMode::AllowSession);
                self.sync_focus_out();
                true
            }
            (KeyCode::Char('n'), false, false, false) => {
                self.handle_tower_permission_key(TowerPermissionMode::Deny);
                self.sync_focus_out();
                true
            }
            (KeyCode::Char('t'), false, false, false) => {
                if let Some(row) = self.current_selected_tower_row() {
                    if self.is_terminal_thread(&row.thread_id)
                        || self.is_group_thread(&row.thread_id)
                    {
                        self.set_persistent_notice(
                            "Execution trace is only available for agent threads",
                        );
                    } else {
                        self.reset_control_tower_state();
                        self.open_trace_inspector(&row.thread_id);
                    }
                }
                true
            }
            (KeyCode::Char('d'), false, false, false) => {
                if let Some(row) = self.current_selected_tower_row() {
                    self.open_worktree_diff_for_tower_row(&row.thread_id);
                }
                true
            }
            (KeyCode::Char('p'), false, false, false) => {
                if let Some(row) = self.current_selected_tower_row() {
                    self.toggle_pin_for_thread(&row.thread_id);
                    self.sync_focus_out();
                }
                true
            }
            (KeyCode::Char('x'), false, false, false) => {
                if let Some(row) = self.current_selected_tower_row() {
                    self.cancel_tower_row_turn(row);
                }
                self.sync_focus_out();
                true
            }
            (KeyCode::Char('f'), false, false, false) => {
                if let Some(ref mut tower) = self.interaction.control_tower {
                    tower.filter = tower.filter.next();
                    tower.armed_protected_approval = None;
                    tower.ensure_selected_visible = true;
                    tower.scroll_y = 0;
                }
                self.sync_control_tower_selection();
                self.sync_focus_out();
                true
            }
            (KeyCode::Char('g'), false, false, false) => {
                let selected_tid = self
                    .current_selected_tower_row()
                    .map(|r| r.thread_id);
                let current_scope = self
                    .interaction
                    .control_tower
                    .as_ref()
                    .map(|t| t.scope.clone());
                match current_scope {
                    Some(TowerScope::Group(_)) => {
                        if let Some(ref mut tower) = self.interaction.control_tower {
                            tower.scope = TowerScope::Workspace;
                            tower.armed_protected_approval = None;
                            tower.ensure_selected_visible = true;
                            tower.scroll_y = 0;
                        }
                        self.sync_control_tower_selection();
                    }
                    Some(TowerScope::Workspace) => {
                        if let Some(group_id) =
                            self.resolve_tower_group_scope_id(selected_tid.as_deref())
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
                    None => {}
                }
                self.sync_focus_out();
                true
            }
            (KeyCode::Char('r'), false, false, false) => {
                self.pending_actions
                    .push_back(AppAction::FetchWorktreeDiffStats { thread_ids: None });
                self.set_typed_notice(
                    StatusNoticeKind::Info,
                    "Refreshing worktree diff stats...",
                    None,
                );
                self.sync_focus_out();
                true
            }
            _ => false,
        }
    }

    pub(super) fn handle_control_tower_press(&mut self, pos: Position) -> bool {
        let Some(hit_tid) = self
            .interaction
            .control_tower
            .as_ref()
            .and_then(|tower| tower.hit_map.iter().find(|h| h.screen_y == pos.y))
            .map(|h| h.thread_id.clone())
        else {
            self.clear_pane_selection();
            return self.is_control_tower_visible();
        };

        let snapshot = self.sync_control_tower_selection();
        let Some(row_idx) = snapshot
            .as_ref()
            .and_then(|s| s.rows.iter().position(|r| r.thread_id == hit_tid))
        else {
            return true;
        };

        let is_double_click = self
            .interaction
            .control_tower
            .as_ref()
            .and_then(|t| t.last_clicked_row.as_ref())
            .is_some_and(|(prev_tid, prev_at)| {
                prev_tid == &hit_tid && prev_at.elapsed() <= TOWER_DOUBLE_CLICK_WINDOW
            });

        self.move_tower_selection(row_idx);
        if let Some(ref mut tower) = self.interaction.control_tower {
            tower.last_clicked_row = Some((hit_tid.clone(), Instant::now()));
        }

        if is_double_click {
            self.jump_to_tower_thread(&hit_tid);
        }
        true
    }
}
