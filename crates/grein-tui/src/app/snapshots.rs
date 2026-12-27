use crossterm::event::KeyEvent;
use grein_core::{SnapshotDiffSummary, SnapshotId, WorkspaceSnapshot};
use ratatui::layout::Position;

use crate::features::snapshots::{
    handle_timeline_key, handle_timeline_press, request_diff_for_selection, resolve_diff_pair,
    selected_snapshot_id, sort_snapshots_newest_first, sync_timeline_selection,
};
pub use crate::features::snapshots::{
    ArmedSnapshotAction, ArmedSnapshotActionKind, SnapshotDiffMode, SnapshotHitRow,
    SnapshotsTimelineState,
};
use crate::features::{FeatureId, HostEffect};
use crate::stage_views::StageViewId;

use super::render_cache::StatusNoticeKind;
use super::types::{App, AppAction, FocusedPane, SidebarView};

pub(crate) fn find_snapshot_for_turn_in<'a>(
    snapshots: &'a [WorkspaceSnapshot],
    trace_id: &str,
) -> Option<&'a WorkspaceSnapshot> {
    snapshots
        .iter()
        .filter(|s| {
            s.turn_id.as_deref() == Some(trace_id)
                || s.node_id.is_some_and(|nid| nid.to_string() == trace_id)
        })
        .max_by_key(|s| {
            (
                s.tool_call_id.is_none(),
                s.trigger == grein_core::SnapshotTrigger::TurnStart,
                s.created_at_ms,
                s.id,
            )
        })
}

pub(crate) fn find_snapshot_for_span_in<'a>(
    snapshots: &'a [WorkspaceSnapshot],
    span: &grein_core::ExecutionSpan,
) -> Option<&'a WorkspaceSnapshot> {
    if span.kind == grein_core::SpanKind::Turn {
        return find_snapshot_for_turn_in(snapshots, &span.trace_id);
    }
    let tool_id = span.span_id.strip_prefix("tool:").unwrap_or(&span.span_id);
    if tool_id.is_empty() {
        return None;
    }
    snapshots
        .iter()
        .filter(|s| {
            s.tool_call_id.as_deref() == Some(tool_id)
                || s.tool_call_id.as_deref() == Some(span.span_id.as_str())
        })
        .max_by_key(|s| (s.created_at_ms, s.id))
}

impl App {
    pub fn is_snapshots_visible(&self) -> bool {
        self.interaction.snapshots_timeline.is_some() && !self.is_worktree_diff_preview()
    }

    pub fn is_focused_snapshots_active(&self) -> bool {
        self.is_snapshots_visible() && (!self.split.is_split() || self.split.is_stage_focused())
    }

    pub fn reset_snapshots_timeline_state(&mut self) {
        self.interaction.snapshots_timeline = None;
    }

    pub fn snapshots_for_thread(&self, thread_id: &str) -> &[WorkspaceSnapshot] {
        self.interaction
            .thread_snapshots
            .get(thread_id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn active_snapshots_list(&self) -> &[WorkspaceSnapshot] {
        let Some(ref tl) = self.interaction.snapshots_timeline else {
            return &[];
        };
        self.snapshots_for_thread(&tl.thread_id)
    }

    pub fn find_snapshot_for_trace_row(
        &self,
        thread_id: &str,
        trace_id: &str,
        tool_call_id: Option<&str>,
    ) -> Option<&WorkspaceSnapshot> {
        let snapshots = self.snapshots_for_thread(thread_id);
        if let Some(raw_tc) = tool_call_id.map(str::trim).filter(|s| !s.is_empty()) {
            let bare_tc = raw_tc.strip_prefix("tool:").unwrap_or(raw_tc);
            if let Some(exact) = snapshots
                .iter()
                .filter(|s| {
                    s.tool_call_id.as_deref() == Some(bare_tc)
                        || s.tool_call_id.as_deref() == Some(raw_tc)
                })
                .max_by_key(|s| (s.created_at_ms, s.id))
            {
                return Some(exact);
            }
        }
        find_snapshot_for_turn_in(snapshots, trace_id)
    }

    pub fn apply_snapshot_pin_updated(
        &mut self,
        thread_id: &str,
        snapshot_id: SnapshotId,
        pinned: bool,
    ) {
        if let Some(entry) = self.interaction.thread_snapshots.get_mut(thread_id) {
            if let Some(snap) = entry.iter_mut().find(|s| s.id == snapshot_id) {
                snap.pinned = pinned;
                return;
            }
        }
        for entry in self.interaction.thread_snapshots.values_mut() {
            if let Some(snap) = entry.iter_mut().find(|s| s.id == snapshot_id) {
                snap.pinned = pinned;
                break;
            }
        }
    }

    pub fn invalidate_snapshots_diff_after_restore(&mut self, thread_id: &str) {
        let effects = {
            let Some(ref mut tl) = self.interaction.snapshots_timeline else {
                return;
            };
            if tl.thread_id != thread_id {
                return;
            }
            tl.clear_diff_preview();
            tl.invalidate_in_flight_diff();
            if tl.show_diff {
                let list = self
                    .interaction
                    .thread_snapshots
                    .get(&tl.thread_id)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                request_diff_for_selection(tl, list)
            } else {
                Vec::new()
            }
        };
        for effect in effects {
            if let HostEffect::QueueAction(act) = effect {
                self.pending_actions.push_back(act);
            }
        }
    }

    pub fn apply_snapshots_loaded(
        &mut self,
        thread_id: &str,
        mut snapshots: Vec<WorkspaceSnapshot>,
    ) {
        sort_snapshots_newest_first(&mut snapshots);
        self.interaction
            .thread_snapshots
            .insert(thread_id.to_string(), snapshots);
        self.sync_snapshots_timeline_selection();
    }

    pub fn apply_snapshot_created(&mut self, snapshot: WorkspaceSnapshot) {
        let tid = snapshot.thread_id.to_string();
        let entry = self.interaction.thread_snapshots.entry(tid).or_default();
        if let Some(existing) = entry.iter_mut().find(|s| s.id == snapshot.id) {
            *existing = snapshot;
        } else {
            entry.insert(0, snapshot);
        }
        sort_snapshots_newest_first(entry);
        self.sync_snapshots_timeline_selection();
    }

    pub fn apply_snapshots_pruned(&mut self, thread_id: &str, snapshot_ids: &[SnapshotId]) {
        if snapshot_ids.is_empty() {
            return;
        }
        if let Some(entry) = self.interaction.thread_snapshots.get_mut(thread_id) {
            entry.retain(|s| !snapshot_ids.contains(&s.id));
        }
        if let Some(ref mut tl) = self.interaction.snapshots_timeline {
            if tl.thread_id == thread_id {
                if tl.diff_preview.as_ref().is_some_and(|d| {
                    snapshot_ids.contains(&d.snapshot_id)
                        || d.compare_to_snapshot_id
                            .is_some_and(|id| snapshot_ids.contains(&id))
                }) {
                    tl.clear_diff_preview();
                }
                if tl.diff_error_pair.is_some_and(|(from_id, to_id)| {
                    snapshot_ids.contains(&from_id)
                        || to_id.is_some_and(|id| snapshot_ids.contains(&id))
                }) {
                    tl.diff_error = None;
                    tl.diff_error_pair = None;
                }
                if tl.diff_loading.is_some_and(|id| snapshot_ids.contains(&id))
                    || tl.diff_from_id.is_some_and(|id| snapshot_ids.contains(&id))
                    || tl
                        .diff_compare_to
                        .is_some_and(|id| snapshot_ids.contains(&id))
                {
                    tl.invalidate_in_flight_diff();
                }
                if tl
                    .armed_action
                    .as_ref()
                    .is_some_and(|a| snapshot_ids.contains(&a.snapshot_id))
                {
                    tl.armed_action = None;
                }
            }
        }
        self.sync_snapshots_timeline_selection();
    }

    pub fn apply_snapshot_diff_loaded(&mut self, diff: SnapshotDiffSummary) {
        self.apply_snapshot_diff_loaded_for_request(diff, None);
    }

    pub fn apply_snapshot_diff_loaded_for_request(
        &mut self,
        diff: SnapshotDiffSummary,
        request_id: Option<u64>,
    ) {
        let Some(ref mut tl) = self.interaction.snapshots_timeline else {
            return;
        };
        if let Some(req_id) = request_id {
            if tl.diff_in_flight_request_id != Some(req_id)
                || tl.diff_from_id != Some(diff.snapshot_id)
                || tl.diff_compare_to != diff.compare_to_snapshot_id
            {
                return;
            }
        }
        let list = self
            .interaction
            .thread_snapshots
            .get(&tl.thread_id)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let expected = if !list.is_empty() {
            selected_snapshot_id(tl, list).and_then(|id| resolve_diff_pair(list, id, tl.diff_mode))
        } else if tl.diff_mode == SnapshotDiffMode::VsLive {
            tl.selected_snapshot_id.map(|id| (id, None))
        } else {
            None
        };
        let matches_in_flight = request_id.is_some()
            || (tl.diff_from_id.is_some()
                && tl.diff_from_id == Some(diff.snapshot_id)
                && tl.diff_compare_to == diff.compare_to_snapshot_id)
            || (tl.diff_from_id.is_none()
                && tl.diff_loading == Some(diff.snapshot_id)
                && diff.compare_to_snapshot_id.is_none());
        if matches_in_flight {
            tl.diff_loading = None;
            tl.diff_from_id = None;
            tl.diff_compare_to = None;
            tl.diff_in_flight_request_id = None;
        }
        if expected == Some((diff.snapshot_id, diff.compare_to_snapshot_id)) {
            tl.diff_preview = Some(diff);
            tl.diff_error = None;
            tl.diff_error_pair = None;
            tl.diff_scroll_y = 0;
            tl.recompute_diff_max_scroll();
        }
    }

    pub fn apply_snapshot_diff_failed(&mut self, snapshot_id: SnapshotId, err: &str) {
        self.apply_snapshot_diff_failed_for_request(snapshot_id, None, None, err);
    }

    pub fn apply_snapshot_diff_failed_for_request(
        &mut self,
        snapshot_id: SnapshotId,
        compare_to: Option<SnapshotId>,
        request_id: Option<u64>,
        err: &str,
    ) {
        let matched = if let Some(ref mut tl) = self.interaction.snapshots_timeline {
            let is_match = if let Some(req_id) = request_id {
                tl.diff_in_flight_request_id == Some(req_id)
                    && tl.diff_from_id == Some(snapshot_id)
                    && tl.diff_compare_to == compare_to
            } else if tl.diff_from_id.is_some() {
                tl.diff_from_id == Some(snapshot_id) && tl.diff_compare_to == compare_to
            } else {
                tl.diff_loading == Some(snapshot_id)
            };
            if is_match {
                let err_to_id = compare_to.or(tl.diff_compare_to);
                tl.diff_loading = None;
                tl.diff_from_id = None;
                tl.diff_compare_to = None;
                tl.diff_in_flight_request_id = None;
                tl.diff_preview = None;
                tl.diff_scroll_y = 0;
                tl.diff_max_scroll = 0;
                tl.diff_error = Some(err.to_string());
                tl.diff_error_pair = Some((snapshot_id, err_to_id));
                true
            } else {
                false
            }
        } else {
            false
        };
        if matched {
            self.set_typed_notice(
                StatusNoticeKind::Warning,
                format!("Snapshot diff failed: {err}"),
                None,
            );
        }
    }

    fn sync_snapshots_timeline_selection(&mut self) {
        let effects = {
            let Some(ref mut tl) = self.interaction.snapshots_timeline else {
                return;
            };
            let Some(list) = self.interaction.thread_snapshots.get(&tl.thread_id) else {
                return;
            };
            sync_timeline_selection(tl, list);
            if tl.show_diff
                && tl.diff_preview.is_none()
                && tl.diff_loading.is_none()
                && tl.diff_error.is_none()
            {
                request_diff_for_selection(tl, list)
            } else {
                Vec::new()
            }
        };
        for effect in effects {
            if let HostEffect::QueueAction(act) = effect {
                self.pending_actions.push_back(act);
            }
        }
    }

    pub fn open_snapshots_timeline(
        &mut self,
        thread_id: Option<&str>,
        preselect: Option<SnapshotId>,
    ) {
        if !self
            .interaction
            .stage_views
            .is_enabled(StageViewId::Snapshots)
        {
            self.set_typed_notice(
                StatusNoticeKind::Warning,
                "Snapshots Timeline is disabled in stage view settings",
                None,
            );
            return;
        }
        let target_tid = thread_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| self.selected_or_active_thread_id());
        if target_tid.is_empty()
            || self.is_group_thread(&target_tid)
            || self.is_terminal_thread(&target_tid)
        {
            self.set_typed_notice(
                StatusNoticeKind::Warning,
                "Snapshots timeline is only available for agent threads",
                None,
            );
            return;
        }

        self.close_all_right_pane_previews();
        self.clear_pane_selection();
        self.worktree_panel.sidebar_view = SidebarView::Grein;
        self.worktree_panel.worktree_filter_active = false;

        let mut state = SnapshotsTimelineState::new(target_tid.clone());
        state.selected_snapshot_id = preselect;
        self.interaction.snapshots_timeline = Some(state);
        self.sync_snapshots_timeline_selection();

        if self.split.is_split() {
            let stage_slot = self.split.stage_slot_id();
            let _ = self.split.focus_slot(stage_slot);
        }
        self.interaction.focused_pane = FocusedPane::Transcript;
        self.sync_focus_out();
        self.pending_actions.push_back(AppAction::ListSnapshots {
            thread_id: target_tid,
        });
    }

    pub fn exit_snapshots_timeline(&mut self) {
        if self.interaction.snapshots_timeline.take().is_none() {
            return;
        }
        self.finish_stage_view_exit();
    }

    pub fn scroll_snapshots_timeline_up(&mut self, lines: usize) {
        if let Some(ref mut tl) = self.interaction.snapshots_timeline {
            tl.scroll_up(lines);
        }
    }

    pub fn scroll_snapshots_timeline_down(&mut self, lines: usize) {
        if let Some(ref mut tl) = self.interaction.snapshots_timeline {
            tl.scroll_down(lines);
        }
    }

    pub fn apply_snapshots_layout(
        &mut self,
        max_scroll: Option<usize>,
        scroll_y: usize,
        hit_map: Vec<SnapshotHitRow>,
        diff_max_scroll: Option<usize>,
        diff_scroll_y: Option<usize>,
        diff_viewport_height: Option<usize>,
    ) {
        let Some(max_scroll) = max_scroll else {
            return;
        };
        let Some(ref mut tl) = self.interaction.snapshots_timeline else {
            return;
        };
        tl.max_scroll = max_scroll;
        tl.scroll_y = scroll_y.min(max_scroll);
        tl.hit_map = hit_map;
        tl.ensure_selected_visible = false;
        if let Some(d_max) = diff_max_scroll {
            tl.diff_max_scroll = d_max;
        }
        if let Some(d_scroll) = diff_scroll_y {
            tl.diff_scroll_y = d_scroll;
        }
        tl.diff_viewport_height = diff_viewport_height;
        tl.diff_box_collapsed = tl.show_diff && diff_viewport_height.is_none();
    }

    pub(super) fn handle_key_snapshots_timeline(&mut self, key: KeyEvent) -> bool {
        let Some(mut tl) = self.interaction.snapshots_timeline.take() else {
            return false;
        };
        let outcome = {
            let host = self.host_view();
            let snapshots = self.snapshots_for_thread(&tl.thread_id);
            handle_timeline_key(&mut tl, snapshots, key, &host)
        };
        self.interaction.snapshots_timeline = Some(tl);
        self.apply_host_effects_for(Some(FeatureId::TimeTravelSnapshots), outcome.effects);
        outcome.handled
    }

    pub(super) fn handle_snapshots_timeline_press(&mut self, pos: Position) -> bool {
        let Some(mut tl) = self.interaction.snapshots_timeline.take() else {
            self.clear_pane_selection();
            return false;
        };
        let outcome = {
            let snapshots = self.snapshots_for_thread(&tl.thread_id);
            handle_timeline_press(&mut tl, snapshots, pos)
        };
        self.interaction.snapshots_timeline = Some(tl);
        self.apply_host_effects_for(Some(FeatureId::TimeTravelSnapshots), outcome.effects);
        self.is_snapshots_visible()
    }
}
