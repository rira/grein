use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use grein_core::{SnapshotDiffSummary, SnapshotId, WorkspaceSnapshot};
use ratatui::layout::{Position, Rect};
use ratatui::widgets::Borders;
use ratatui::Frame;

use crate::render::snapshots_pane::render_snapshots_timeline_with_list;
use crate::status::now_epoch_ms;

use super::snapshots::{
    handle_timeline_key, handle_timeline_press, resolve_diff_pair, selected_snapshot_id,
    sort_snapshots_newest_first, sync_timeline_selection, SnapshotHitRow, SnapshotsTimelineState,
    SNAPSHOTS_DESCRIPTOR,
};
use super::spi::{
    FeatureDescriptor, FeatureEventOutcome, HostEffect, HostView, StageFeatureComponent,
};

#[derive(Debug, Default)]
pub struct SnapshotsFeature {
    state: Option<SnapshotsTimelineState>,
    snapshots: Vec<WorkspaceSnapshot>,
    thread_title: String,
    tick_count: u64,
}

impl SnapshotsFeature {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn open(
        &mut self,
        thread_id: impl Into<String>,
        thread_title: impl Into<String>,
        preselect: Option<SnapshotId>,
    ) {
        let mut state = SnapshotsTimelineState::new(thread_id);
        state.selected_snapshot_id = preselect;
        sync_timeline_selection(&mut state, &self.snapshots);
        self.thread_title = thread_title.into();
        self.state = Some(state);
    }

    pub fn set_snapshots(&mut self, mut snapshots: Vec<WorkspaceSnapshot>) {
        sort_snapshots_newest_first(&mut snapshots);
        self.snapshots = snapshots;
        if let Some(ref mut state) = self.state {
            sync_timeline_selection(state, &self.snapshots);
        }
    }

    pub fn set_tick_count(&mut self, tick_count: u64) {
        self.tick_count = tick_count;
    }

    pub fn apply_diff_loaded(&mut self, diff: SnapshotDiffSummary) {
        let Some(ref mut state) = self.state else {
            return;
        };
        let expected = selected_snapshot_id(state, &self.snapshots)
            .and_then(|id| resolve_diff_pair(&self.snapshots, id, state.diff_mode));
        if (state.diff_from_id == Some(diff.snapshot_id)
            && state.diff_compare_to == diff.compare_to_snapshot_id)
            || (state.diff_from_id.is_none()
                && state.diff_loading == Some(diff.snapshot_id)
                && diff.compare_to_snapshot_id.is_none())
        {
            state.diff_loading = None;
            state.diff_from_id = None;
            state.diff_compare_to = None;
            state.diff_in_flight_request_id = None;
        }
        if expected == Some((diff.snapshot_id, diff.compare_to_snapshot_id)) {
            state.diff_preview = Some(diff);
            state.diff_error = None;
            state.diff_error_pair = None;
            state.diff_scroll_y = 0;
            state.recompute_diff_max_scroll();
        }
    }

    pub fn apply_layout(
        &mut self,
        max_scroll: Option<usize>,
        scroll_y: usize,
        hit_map: Vec<SnapshotHitRow>,
    ) {
        let Some(max_scroll) = max_scroll else {
            return;
        };
        let Some(ref mut state) = self.state else {
            return;
        };
        state.max_scroll = max_scroll;
        state.scroll_y = scroll_y.min(max_scroll);
        state.hit_map = hit_map;
        state.ensure_selected_visible = false;
    }

    pub fn state(&self) -> Option<&SnapshotsTimelineState> {
        self.state.as_ref()
    }

    pub fn state_mut(&mut self) -> Option<&mut SnapshotsTimelineState> {
        self.state.as_mut()
    }

    pub fn snapshots(&self) -> &[WorkspaceSnapshot] {
        &self.snapshots
    }
}

impl StageFeatureComponent for SnapshotsFeature {
    fn descriptor(&self) -> &'static FeatureDescriptor {
        &SNAPSHOTS_DESCRIPTOR
    }

    fn is_active(&self) -> bool {
        self.state.is_some()
    }

    fn close(&mut self) -> Vec<HostEffect> {
        if self.state.take().is_none() {
            return Vec::new();
        }
        vec![
            HostEffect::ClearPaneSelection,
            HostEffect::ResetFocusToComposer,
            HostEffect::SyncFocusOut,
        ]
    }

    fn on_key(
        &mut self,
        key: crossterm::event::KeyEvent,
        host: &HostView<'_>,
    ) -> FeatureEventOutcome {
        let Some(ref mut state) = self.state else {
            return FeatureEventOutcome::unhandled();
        };
        let outcome = handle_timeline_key(state, &self.snapshots, key, host);
        if outcome
            .effects
            .iter()
            .any(|effect| matches!(effect, HostEffect::CloseSelf))
        {
            self.state = None;
        }
        outcome
    }

    fn on_mouse(&mut self, mouse: MouseEvent, _host: &HostView<'_>) -> FeatureEventOutcome {
        let Some(ref mut state) = self.state else {
            return FeatureEventOutcome::unhandled();
        };
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => handle_timeline_press(
                state,
                &self.snapshots,
                Position::new(mouse.column, mouse.row),
            ),
            MouseEventKind::ScrollUp => {
                state.scroll_up(3);
                FeatureEventOutcome::handled_empty()
            }
            MouseEventKind::ScrollDown => {
                state.scroll_down(3);
                FeatureEventOutcome::handled_empty()
            }
            _ => FeatureEventOutcome::unhandled(),
        }
    }

    fn render(&mut self, f: &mut Frame<'_>, area: Rect, host: &HostView<'_>) {
        let Some(ref mut state) = self.state else {
            return;
        };
        let title = if self.thread_title.is_empty() {
            state.thread_id.as_str()
        } else {
            self.thread_title.as_str()
        };
        let pane_focused = !host.is_split || host.stage_focused;
        let res = render_snapshots_timeline_with_list(
            f,
            area,
            title,
            &self.snapshots,
            state,
            Borders::ALL,
            pane_focused,
            None,
            self.tick_count,
            now_epoch_ms(),
            host.theme,
        );
        if res.inner_rect.is_some() {
            state.max_scroll = res.max_scroll;
            state.scroll_y = res.scroll_y.min(res.max_scroll);
            state.hit_map = res.hit_map;
            state.ensure_selected_visible = false;
            if let Some(d_max) = res.diff_max_scroll {
                state.diff_max_scroll = d_max;
            }
            if let Some(d_scroll) = res.diff_scroll_y {
                state.diff_scroll_y = d_scroll;
            }
            state.diff_viewport_height = res.diff_viewport_height;
            state.diff_box_collapsed = state.show_diff && res.diff_viewport_height.is_none();
        }
    }
}
