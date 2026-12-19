use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use grein_core::{SnapshotDiffSummary, SnapshotId, WorkspaceSnapshot};
use ratatui::layout::Position;

use crate::stage_views::StageViewId;

use super::render_cache::StatusNoticeKind;
use super::types::{App, AppAction, FocusedPane, SidebarView};

const SNAPSHOT_DOUBLE_CLICK_WINDOW: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotHitRow {
    pub screen_y: u16,
    pub snapshot_id: SnapshotId,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArmedSnapshotActionKind {
    RewindAndFork,
    RestoreFilesOnly,
    RestoreWithConversation,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArmedSnapshotAction {
    pub snapshot_id: SnapshotId,
    pub kind: ArmedSnapshotActionKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotsTimelineState {
    pub thread_id: String,
    pub selected_row: usize,
    pub selected_snapshot_id: Option<SnapshotId>,
    pub scroll_y: usize,
    pub max_scroll: usize,
    pub ensure_selected_visible: bool,
    pub hit_map: Vec<SnapshotHitRow>,
    pub diff_preview: Option<SnapshotDiffSummary>,
    pub diff_loading: Option<SnapshotId>,
    pub diff_scroll_y: usize,
    pub show_diff: bool,
    pub armed_action: Option<ArmedSnapshotAction>,
    pub last_clicked_id: Option<(SnapshotId, Instant)>,
}

impl SnapshotsTimelineState {
    pub fn new(thread_id: impl Into<String>) -> Self {
        Self {
            thread_id: thread_id.into(),
            selected_row: 0,
            selected_snapshot_id: None,
            scroll_y: 0,
            max_scroll: 0,
            ensure_selected_visible: true,
            hit_map: Vec::new(),
            diff_preview: None,
            diff_loading: None,
            diff_scroll_y: 0,
            show_diff: false,
            armed_action: None,
            last_clicked_id: None,
        }
    }

    pub fn scroll_up(&mut self, lines: usize) {
        if self.show_diff {
            self.diff_scroll_y = self.diff_scroll_y.saturating_sub(lines);
        } else {
            self.scroll_y = self.scroll_y.saturating_sub(lines);
            self.ensure_selected_visible = false;
        }
    }

    pub fn scroll_down(&mut self, lines: usize) {
        if self.show_diff {
            let max_diff_scroll = self
                .diff_preview
                .as_ref()
                .map(|d| {
                    let count = d.diff_text.lines().count() + usize::from(d.truncated);
                    count.saturating_sub(1)
                })
                .unwrap_or(0);
            self.diff_scroll_y = self.diff_scroll_y.saturating_add(lines).min(max_diff_scroll);
        } else {
            self.scroll_y = self.scroll_y.saturating_add(lines).min(self.max_scroll);
            self.ensure_selected_visible = false;
        }
    }

    fn clear_diff_preview(&mut self) {
        self.diff_preview = None;
        self.diff_scroll_y = 0;
    }
}

fn sort_snapshots_newest_first(snapshots: &mut [WorkspaceSnapshot]) {
    snapshots.sort_by(|a, b| {
        b.created_at_ms
            .cmp(&a.created_at_ms)
            .then_with(|| b.id.cmp(&a.id))
    });
}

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
        let mut refresh_id: Option<SnapshotId> = None;
        if let Some(ref mut tl) = self.interaction.snapshots_timeline {
            if tl.thread_id == thread_id {
                tl.clear_diff_preview();
                tl.diff_loading = None;
                if tl.show_diff {
                    refresh_id = tl.selected_snapshot_id;
                    if let Some(sid) = refresh_id {
                        tl.diff_loading = Some(sid);
                    }
                }
            }
        }
        if let Some(snapshot_id) = refresh_id {
            self.pending_actions.push_back(AppAction::PreviewSnapshotDiff {
                snapshot_id,
                compare_to: None,
            });
        }
    }

    pub fn apply_snapshots_loaded(&mut self, thread_id: &str, mut snapshots: Vec<WorkspaceSnapshot>) {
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
                if tl.diff_preview.as_ref().is_some_and(|d| snapshot_ids.contains(&d.snapshot_id)) {
                    tl.clear_diff_preview();
                }
                if tl.diff_loading.is_some_and(|id| snapshot_ids.contains(&id)) {
                    tl.diff_loading = None;
                }
                if tl.armed_action.as_ref().is_some_and(|a| snapshot_ids.contains(&a.snapshot_id)) {
                    tl.armed_action = None;
                }
            }
        }
        self.sync_snapshots_timeline_selection();
    }

    pub fn apply_snapshot_diff_loaded(&mut self, diff: SnapshotDiffSummary) {
        let Some(ref mut tl) = self.interaction.snapshots_timeline else {
            return;
        };
        if tl.diff_loading == Some(diff.snapshot_id) {
            tl.diff_loading = None;
        }
        if tl.selected_snapshot_id == Some(diff.snapshot_id) {
            tl.diff_preview = Some(diff);
            tl.diff_scroll_y = 0;
        }
    }

    pub fn apply_snapshot_diff_failed(&mut self, snapshot_id: SnapshotId, err: &str) {
        if let Some(ref mut tl) = self.interaction.snapshots_timeline {
            if tl.diff_loading == Some(snapshot_id) {
                tl.diff_loading = None;
                tl.show_diff = false;
                tl.diff_scroll_y = 0;
            }
        }
        self.set_typed_notice(StatusNoticeKind::Warning, format!("Snapshot diff failed: {err}"), None);
    }

    fn sync_snapshots_timeline_selection(&mut self) {
        let Some(ref mut tl) = self.interaction.snapshots_timeline else {
            return;
        };
        let Some(list) = self.interaction.thread_snapshots.get(&tl.thread_id) else {
            return;
        };
        if list.is_empty() {
            tl.selected_row = 0;
            tl.selected_snapshot_id = None;
            tl.armed_action = None;
            tl.diff_loading = None;
            tl.clear_diff_preview();
            return;
        }
        let matched = tl.selected_snapshot_id.and_then(|id| list.iter().position(|s| s.id == id));
        let new_idx = matched.unwrap_or_else(|| tl.selected_row.min(list.len() - 1));
        let new_id = list[new_idx].id;
        tl.selected_row = new_idx;
        tl.selected_snapshot_id = Some(new_id);
        if tl.armed_action.as_ref().is_some_and(|a| a.snapshot_id != new_id) {
            tl.armed_action = None;
        }
        if tl.diff_preview.as_ref().is_some_and(|d| d.snapshot_id != new_id) {
            tl.clear_diff_preview();
        }
        if tl.diff_loading.is_some_and(|id| id != new_id) {
            tl.diff_loading = None;
        }
    }

    pub fn open_snapshots_timeline(
        &mut self,
        thread_id: Option<&str>,
        preselect: Option<SnapshotId>,
    ) {
        if !self.interaction.stage_views.is_enabled(StageViewId::Snapshots) {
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
        self.pending_actions.push_back(AppAction::ListSnapshots { thread_id: target_tid });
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
    ) {
        let Some(max_scroll) = max_scroll else { return; };
        let Some(ref mut tl) = self.interaction.snapshots_timeline else { return; };
        tl.max_scroll = max_scroll;
        tl.scroll_y = scroll_y.min(max_scroll);
        tl.hit_map = hit_map;
        tl.ensure_selected_visible = false;
    }

    fn selected_snapshot_id_in_timeline(&self) -> Option<SnapshotId> {
        let tl = self.interaction.snapshots_timeline.as_ref()?;
        let list = self.snapshots_for_thread(&tl.thread_id);
        if list.is_empty() {
            return tl.selected_snapshot_id;
        }
        tl.selected_snapshot_id
            .filter(|id| list.iter().any(|s| s.id == *id))
            .or_else(|| list.get(tl.selected_row).map(|s| s.id))
    }

    fn move_snapshots_row(&mut self, target_row: usize) {
        let count = self.active_snapshots_list().len();
        let mut diff_to_fetch: Option<SnapshotId> = None;
        {
            let Some(ref mut tl) = self.interaction.snapshots_timeline else { return; };
            if count == 0 {
                tl.selected_row = 0;
                tl.selected_snapshot_id = None;
                tl.armed_action = None;
                tl.diff_loading = None;
                tl.clear_diff_preview();
                return;
            }
            let clamped = target_row.min(count - 1);
            let new_id = self
                .interaction
                .thread_snapshots
                .get(&tl.thread_id)
                .and_then(|list| list.get(clamped))
                .map(|s| s.id);
            let changed = new_id != tl.selected_snapshot_id;
            tl.selected_row = clamped;
            tl.selected_snapshot_id = new_id;
            tl.ensure_selected_visible = true;
            if changed {
                tl.armed_action = None;
                if tl.diff_preview.as_ref().map(|d| d.snapshot_id) != new_id {
                    tl.clear_diff_preview();
                }
                if tl.show_diff {
                    if let Some(id) = new_id {
                        if tl.diff_preview.as_ref().is_none_or(|d| d.snapshot_id != id)
                            && tl.diff_loading != Some(id)
                        {
                            tl.diff_loading = Some(id);
                            diff_to_fetch = Some(id);
                        }
                    }
                }
            }
        }
        if let Some(snapshot_id) = diff_to_fetch {
            self.pending_actions.push_back(AppAction::PreviewSnapshotDiff {
                snapshot_id,
                compare_to: None,
            });
        }
    }

    fn toggle_selected_snapshot_diff(&mut self) {
        let Some(selected_id) = self.selected_snapshot_id_in_timeline() else {
            self.set_typed_notice(StatusNoticeKind::Info, "No snapshot selected", None);
            return;
        };
        let mut fetch_id: Option<SnapshotId> = None;
        if let Some(ref mut tl) = self.interaction.snapshots_timeline {
            if tl.show_diff {
                tl.show_diff = false;
                tl.diff_scroll_y = 0;
            } else {
                tl.show_diff = true;
                tl.diff_scroll_y = 0;
                if !tl.diff_preview.as_ref().is_some_and(|d| d.snapshot_id == selected_id) {
                    tl.diff_preview = None;
                    tl.diff_loading = Some(selected_id);
                    fetch_id = Some(selected_id);
                }
            }
        }
        if let Some(snapshot_id) = fetch_id {
            self.pending_actions.push_back(AppAction::PreviewSnapshotDiff {
                snapshot_id,
                compare_to: None,
            });
        }
    }

    fn arm_snapshot_action(&mut self, kind: ArmedSnapshotActionKind) {
        let Some(snapshot_id) = self.selected_snapshot_id_in_timeline() else {
            self.set_typed_notice(StatusNoticeKind::Info, "No snapshot selected", None);
            return;
        };
        if let Some(ref mut tl) = self.interaction.snapshots_timeline {
            tl.armed_action = Some(ArmedSnapshotAction { snapshot_id, kind });
        }
        let (notice_kind, msg) = match kind {
            ArmedSnapshotActionKind::RewindAndFork => (
                StatusNoticeKind::Info,
                "Rewind & fork armed — press y to confirm or n/Esc to cancel",
            ),
            ArmedSnapshotActionKind::RestoreFilesOnly => (
                StatusNoticeKind::Warning,
                "Restore files only armed — press y to confirm or n/Esc to cancel",
            ),
            ArmedSnapshotActionKind::RestoreWithConversation => (
                StatusNoticeKind::Warning,
                "Restore files & conversation armed — press y to confirm or n/Esc to cancel",
            ),
        };
        self.set_typed_notice(notice_kind, msg, None);
    }

    fn confirm_armed_snapshot_action(&mut self) -> bool {
        let Some(armed) = self
            .interaction
            .snapshots_timeline
            .as_mut()
            .and_then(|tl| tl.armed_action.take())
        else {
            return false;
        };
        let (action, msg) = match armed.kind {
            ArmedSnapshotActionKind::RewindAndFork => (
                AppAction::RewindAndForkSnapshot {
                    snapshot_id: armed.snapshot_id,
                    title: None,
                },
                "Rewinding & forking workspace...",
            ),
            ArmedSnapshotActionKind::RestoreFilesOnly => (
                AppAction::RestoreSnapshot {
                    snapshot_id: armed.snapshot_id,
                    restore_conversation: false,
                },
                "Restoring workspace files from snapshot...",
            ),
            ArmedSnapshotActionKind::RestoreWithConversation => (
                AppAction::RestoreSnapshot {
                    snapshot_id: armed.snapshot_id,
                    restore_conversation: true,
                },
                "Restoring workspace files & conversation...",
            ),
        };
        self.pending_actions.push_back(action);
        self.set_typed_notice(StatusNoticeKind::Info, msg, None);
        true
    }

    pub(super) fn handle_key_snapshots_timeline(&mut self, key: KeyEvent) -> bool {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        let no_ctrl_alt = !ctrl && !alt;
        if self.interaction.snapshots_timeline.is_none() {
            return false;
        }
        if (key.code == KeyCode::Esc && no_ctrl_alt)
            || (key.code == KeyCode::Char('n') && no_ctrl_alt && !shift)
        {
            if self.interaction.snapshots_timeline.as_mut().is_some_and(|tl| tl.armed_action.take().is_some()) {
                self.set_typed_notice(StatusNoticeKind::Info, "Snapshot action disarmed", None);
            } else if key.code == KeyCode::Esc && self.interaction.pane_selection.is_some() {
                self.clear_pane_selection();
            } else if self.interaction.snapshots_timeline.as_ref().is_some_and(|tl| tl.show_diff) {
                if let Some(ref mut tl) = self.interaction.snapshots_timeline {
                    tl.show_diff = false;
                    tl.diff_scroll_y = 0;
                }
            } else {
                self.exit_snapshots_timeline();
            }
            self.sync_focus_out();
            return true;
        }
        if key.code == KeyCode::Char('q') && no_ctrl_alt && !shift {
            self.exit_snapshots_timeline();
            self.sync_focus_out();
            return true;
        }
        if !matches!((key.code, ctrl, alt, shift), (KeyCode::Char('y'), false, false, false)) {
            if let Some(ref mut tl) = self.interaction.snapshots_timeline {
                tl.armed_action = None;
            }
        }

        match (key.code, ctrl, alt, shift) {
            (KeyCode::PageUp, false, false, false) | (KeyCode::Char('u' | 'U'), true, false, _) => {
                let step = self.half_page_scroll_lines();
                self.scroll_snapshots_timeline_up(step);
            }
            (KeyCode::PageDown, false, false, false) | (KeyCode::Char('d' | 'D'), true, false, _) => {
                let step = self.half_page_scroll_lines();
                self.scroll_snapshots_timeline_down(step);
            }
            (KeyCode::Char('b' | 'B'), true, false, _) => {
                let step = self.full_page_scroll_lines();
                self.scroll_snapshots_timeline_up(step);
            }
            (KeyCode::Char('f' | 'F'), true, false, _) => {
                let step = self.full_page_scroll_lines();
                self.scroll_snapshots_timeline_down(step);
            }
            (KeyCode::Up, false, false, false) | (KeyCode::Char('k'), false, false, false) => {
                let cur = self.interaction.snapshots_timeline.as_ref().map_or(0, |tl| tl.selected_row);
                self.move_snapshots_row(cur.saturating_sub(1));
            }
            (KeyCode::Down, false, false, false) | (KeyCode::Char('j'), false, false, false) => {
                let cur = self.interaction.snapshots_timeline.as_ref().map_or(0, |tl| tl.selected_row);
                self.move_snapshots_row(cur.saturating_add(1));
            }
            (KeyCode::Home, false, false, false) => self.move_snapshots_row(0),
            (KeyCode::End, false, false, false) => {
                let last = self.active_snapshots_list().len().saturating_sub(1);
                self.move_snapshots_row(last);
            }
            (KeyCode::Char('d'), false, false, false) => self.toggle_selected_snapshot_diff(),
            (KeyCode::Char('p'), false, false, false) => {
                let toggle = self.selected_snapshot_id_in_timeline().and_then(|sid| {
                    let tid = self
                        .interaction
                        .snapshots_timeline
                        .as_ref()
                        .map(|tl| tl.thread_id.clone())?;
                    let cur_pinned = self
                        .snapshots_for_thread(&tid)
                        .iter()
                        .find(|s| s.id == sid)
                        .map(|s| s.pinned)?;
                    Some((tid, sid, !cur_pinned))
                });
                if let Some((thread_id, snapshot_id, pinned)) = toggle {
                    self.pending_actions.push_back(AppAction::SetSnapshotPinned {
                        thread_id,
                        snapshot_id,
                        pinned,
                    });
                    self.set_typed_notice(
                        StatusNoticeKind::Info,
                        "Updating checkpoint pin...",
                        None,
                    );
                } else {
                    self.set_typed_notice(StatusNoticeKind::Info, "No snapshot selected", None);
                }
            }
            (KeyCode::Char('f'), false, false, false) | (KeyCode::Enter, false, false, false) => {
                self.arm_snapshot_action(ArmedSnapshotActionKind::RewindAndFork);
            }
            (KeyCode::Char('r'), false, false, false) => {
                self.arm_snapshot_action(ArmedSnapshotActionKind::RestoreFilesOnly);
            }
            (KeyCode::Char('R'), false, false, _) => {
                self.arm_snapshot_action(ArmedSnapshotActionKind::RestoreWithConversation);
            }
            (KeyCode::Char('s'), false, false, false) => {
                if let Some(tid) = self.interaction.snapshots_timeline.as_ref().map(|tl| tl.thread_id.clone()) {
                    self.pending_actions.push_back(AppAction::CreateSnapshot {
                        thread_id: tid,
                        label: None,
                        pinned: true,
                    });
                    self.set_typed_notice(StatusNoticeKind::Info, "Saving checkpoint...", None);
                }
            }
            (KeyCode::Char('y'), false, false, false) => {
                let _ = self.confirm_armed_snapshot_action();
            }
            _ => {
                if no_ctrl_alt && matches!(key.code, KeyCode::Char(_)) {
                    self.set_persistent_notice(
                        "Snapshots timeline is read-only — press Esc to return",
                    );
                }
            }
        }
        self.sync_focus_out();
        true
    }

    pub(super) fn handle_snapshots_timeline_press(&mut self, pos: Position) -> bool {
        let Some(hit_id) = self
            .interaction
            .snapshots_timeline
            .as_ref()
            .and_then(|tl| tl.hit_map.iter().find(|h| h.screen_y == pos.y))
            .map(|h| h.snapshot_id)
        else {
            self.clear_pane_selection();
            return self.is_snapshots_visible();
        };
        let is_double_click = self
            .interaction
            .snapshots_timeline
            .as_ref()
            .and_then(|tl| tl.last_clicked_id)
            .is_some_and(|(prev_id, prev_at)| {
                prev_id == hit_id && prev_at.elapsed() <= SNAPSHOT_DOUBLE_CLICK_WINDOW
            });
        if let Some(row) = self.active_snapshots_list().iter().position(|s| s.id == hit_id) {
            self.move_snapshots_row(row);
        }
        if let Some(ref mut tl) = self.interaction.snapshots_timeline {
            tl.last_clicked_id = Some((hit_id, Instant::now()));
        }
        if is_double_click {
            self.toggle_selected_snapshot_diff();
        }
        true
    }
}
