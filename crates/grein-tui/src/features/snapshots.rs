use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

static NEXT_DIFF_REQUEST_ID: AtomicU64 = AtomicU64::new(1);

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use grein_core::{SnapshotDiffSummary, SnapshotId, WorkspaceSnapshot};
use ratatui::layout::{Position, Rect};
use ratatui::widgets::Borders;
use ratatui::Frame;

use crate::app::AppAction;
use crate::render::snapshots_pane::render_snapshots_timeline_with_list;
use crate::status::now_epoch_ms;

use super::spi::{
    FeatureCommandSpec, FeatureDescriptor, FeatureEventOutcome, FeatureId, FeatureKeybindSpec,
    FeatureKind, HostEffect, HostView, KeyScope, NoticeKind, StageFeatureComponent,
};

pub const SNAPSHOT_DOUBLE_CLICK_WINDOW: Duration = Duration::from_millis(500);

pub static SNAPSHOTS_DESCRIPTOR: FeatureDescriptor = FeatureDescriptor {
    id: FeatureId::TimeTravelSnapshots,
    slug: "snapshots",
    name: "Time-Travel Snapshots",
    description: "Workspace checkpoint timeline stage view",
    kind: FeatureKind::StageView,
    commands: &[
        FeatureCommandSpec {
            name: "snapshots",
            aliases: &[
                "snapshot",
                "snaps",
                "checkpoint",
                "checkpoints",
                "timeline",
                "rewind",
            ],
            description: "Open workspace snapshots timeline",
        },
        FeatureCommandSpec {
            name: "checkpoint",
            aliases: &[],
            description: "Save a pinned workspace checkpoint snapshot",
        },
    ],
    keybinds: &[
        FeatureKeybindSpec {
            action_id: "move_up",
            scope: KeyScope::FeatureView(FeatureId::TimeTravelSnapshots),
            default_chords: &["k", "up"],
            description: "Select previous snapshot",
        },
        FeatureKeybindSpec {
            action_id: "move_down",
            scope: KeyScope::FeatureView(FeatureId::TimeTravelSnapshots),
            default_chords: &["j", "down"],
            description: "Select next snapshot",
        },
        FeatureKeybindSpec {
            action_id: "jump_top",
            scope: KeyScope::FeatureView(FeatureId::TimeTravelSnapshots),
            default_chords: &["home"],
            description: "Jump to newest snapshot",
        },
        FeatureKeybindSpec {
            action_id: "jump_bottom",
            scope: KeyScope::FeatureView(FeatureId::TimeTravelSnapshots),
            default_chords: &["end"],
            description: "Jump to oldest snapshot",
        },
        FeatureKeybindSpec {
            action_id: "scroll_half_up",
            scope: KeyScope::FeatureView(FeatureId::TimeTravelSnapshots),
            default_chords: &["pageup", "ctrl+u"],
            description: "Scroll timeline or diff half-page up",
        },
        FeatureKeybindSpec {
            action_id: "scroll_half_down",
            scope: KeyScope::FeatureView(FeatureId::TimeTravelSnapshots),
            default_chords: &["pagedown", "ctrl+d"],
            description: "Scroll timeline or diff half-page down",
        },
        FeatureKeybindSpec {
            action_id: "scroll_page_up",
            scope: KeyScope::FeatureView(FeatureId::TimeTravelSnapshots),
            default_chords: &["ctrl+b"],
            description: "Scroll timeline or diff full page up",
        },
        FeatureKeybindSpec {
            action_id: "scroll_page_down",
            scope: KeyScope::FeatureView(FeatureId::TimeTravelSnapshots),
            default_chords: &["ctrl+f"],
            description: "Scroll timeline or diff full page down",
        },
        FeatureKeybindSpec {
            action_id: "toggle_diff",
            scope: KeyScope::FeatureView(FeatureId::TimeTravelSnapshots),
            default_chords: &["d"],
            description: "Toggle diff preview for selected snapshot",
        },
        FeatureKeybindSpec {
            action_id: "toggle_diff_mode",
            scope: KeyScope::FeatureView(FeatureId::TimeTravelSnapshots),
            default_chords: &["tab", "backtab"],
            description: "Toggle diff mode between live workspace and previous snapshot",
        },
        FeatureKeybindSpec {
            action_id: "toggle_pin",
            scope: KeyScope::FeatureView(FeatureId::TimeTravelSnapshots),
            default_chords: &["p"],
            description: "Pin or unpin selected snapshot",
        },
        FeatureKeybindSpec {
            action_id: "arm_fork",
            scope: KeyScope::FeatureView(FeatureId::TimeTravelSnapshots),
            default_chords: &["f", "enter"],
            description: "Arm rewind-and-fork from selected snapshot",
        },
        FeatureKeybindSpec {
            action_id: "arm_restore_files",
            scope: KeyScope::FeatureView(FeatureId::TimeTravelSnapshots),
            default_chords: &["r"],
            description: "Arm file-only restore from selected snapshot",
        },
        FeatureKeybindSpec {
            action_id: "arm_restore_with_conversation",
            scope: KeyScope::FeatureView(FeatureId::TimeTravelSnapshots),
            default_chords: &["R"],
            description: "Arm files-and-conversation restore from selected snapshot",
        },
        FeatureKeybindSpec {
            action_id: "save_checkpoint",
            scope: KeyScope::FeatureView(FeatureId::TimeTravelSnapshots),
            default_chords: &["s"],
            description: "Save a pinned manual checkpoint",
        },
        FeatureKeybindSpec {
            action_id: "confirm_armed",
            scope: KeyScope::FeatureView(FeatureId::TimeTravelSnapshots),
            default_chords: &["y"],
            description: "Confirm armed snapshot action",
        },
        FeatureKeybindSpec {
            action_id: "disarm_or_cancel",
            scope: KeyScope::FeatureView(FeatureId::TimeTravelSnapshots),
            default_chords: &["n"],
            description: "Disarm action, hide diff, or close timeline",
        },
        FeatureKeybindSpec {
            action_id: "close",
            scope: KeyScope::FeatureView(FeatureId::TimeTravelSnapshots),
            default_chords: &["q", "esc"],
            description: "Close snapshots timeline",
        },
    ],
};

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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SnapshotDiffMode {
    #[default]
    VsLive,
    VsPrevious,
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
    pub diff_mode: SnapshotDiffMode,
    pub diff_from_id: Option<SnapshotId>,
    pub diff_compare_to: Option<SnapshotId>,
    pub diff_request_seq: u64,
    pub diff_in_flight_request_id: Option<u64>,
    pub diff_error: Option<String>,
    pub diff_error_pair: Option<(SnapshotId, Option<SnapshotId>)>,
    pub diff_scroll_y: usize,
    pub diff_max_scroll: usize,
    pub diff_viewport_height: Option<usize>,
    pub diff_box_collapsed: bool,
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
            diff_mode: SnapshotDiffMode::VsLive,
            diff_from_id: None,
            diff_compare_to: None,
            diff_request_seq: 0,
            diff_in_flight_request_id: None,
            diff_error: None,
            diff_error_pair: None,
            diff_scroll_y: 0,
            diff_max_scroll: 0,
            diff_viewport_height: None,
            diff_box_collapsed: false,
            show_diff: false,
            armed_action: None,
            last_clicked_id: None,
        }
    }

    pub fn scroll_up(&mut self, lines: usize) {
        if self.show_diff && !self.diff_box_collapsed {
            self.diff_scroll_y = self.diff_scroll_y.saturating_sub(lines);
        } else {
            self.scroll_y = self.scroll_y.saturating_sub(lines);
            self.ensure_selected_visible = false;
        }
    }

    pub fn scroll_down(&mut self, lines: usize) {
        if self.show_diff && !self.diff_box_collapsed {
            let max_diff_scroll = if self.diff_viewport_height.is_some() {
                self.diff_max_scroll
            } else {
                self.diff_preview
                    .as_ref()
                    .map(|d| {
                        let count = d.diff_text.lines().count() + usize::from(d.truncated);
                        count.saturating_sub(1)
                    })
                    .unwrap_or(0)
            };
            self.diff_scroll_y = self.diff_scroll_y.saturating_add(lines).min(max_diff_scroll);
        } else {
            self.scroll_y = self.scroll_y.saturating_add(lines).min(self.max_scroll);
            self.ensure_selected_visible = false;
        }
    }

    pub fn next_diff_request_id(&mut self) -> u64 {
        let id = NEXT_DIFF_REQUEST_ID.fetch_add(1, Ordering::Relaxed);
        self.diff_request_seq = id;
        id
    }

    pub fn invalidate_in_flight_diff(&mut self) {
        let _ = self.next_diff_request_id();
        self.diff_loading = None;
        self.diff_from_id = None;
        self.diff_compare_to = None;
        self.diff_in_flight_request_id = None;
    }

    pub fn recompute_diff_max_scroll(&mut self) {
        if let (Some(vp_h), Some(d)) = (self.diff_viewport_height, self.diff_preview.as_ref()) {
            let count = d.diff_text.lines().count() + usize::from(d.truncated);
            self.diff_max_scroll = count.saturating_sub(vp_h);
        } else {
            self.diff_max_scroll = 0;
        }
    }

    pub fn clear_diff_preview(&mut self) {
        self.diff_preview = None;
        self.diff_scroll_y = 0;
        self.diff_max_scroll = 0;
        self.diff_error = None;
        self.diff_error_pair = None;
    }
}

pub fn previous_snapshot_id(
    snapshots: &[WorkspaceSnapshot],
    selected_id: SnapshotId,
) -> Option<SnapshotId> {
    let idx = snapshots.iter().position(|s| s.id == selected_id)?;
    snapshots.get(idx + 1).map(|s| s.id)
}

pub fn resolve_diff_pair(
    snapshots: &[WorkspaceSnapshot],
    selected_id: SnapshotId,
    mode: SnapshotDiffMode,
) -> Option<(SnapshotId, Option<SnapshotId>)> {
    match mode {
        SnapshotDiffMode::VsLive => Some((selected_id, None)),
        SnapshotDiffMode::VsPrevious => {
            previous_snapshot_id(snapshots, selected_id).map(|prev| (prev, Some(selected_id)))
        }
    }
}

pub fn request_diff_for_selection(
    state: &mut SnapshotsTimelineState,
    snapshots: &[WorkspaceSnapshot],
) -> Vec<HostEffect> {
    let Some(selected_id) = selected_snapshot_id(state, snapshots) else {
        return Vec::new();
    };
    state.selected_snapshot_id = Some(selected_id);
    let Some((from_id, to_id)) = resolve_diff_pair(snapshots, selected_id, state.diff_mode) else {
        state.clear_diff_preview();
        state.invalidate_in_flight_diff();
        return Vec::new();
    };
    let preview_matches = state
        .diff_preview
        .as_ref()
        .is_some_and(|d| d.snapshot_id == from_id && d.compare_to_snapshot_id == to_id);
    let loading_matches = state.diff_loading == Some(selected_id)
        && state.diff_from_id == Some(from_id)
        && state.diff_compare_to == to_id;
    if preview_matches || loading_matches {
        return Vec::new();
    }
    state.clear_diff_preview();
    let request_id = state.next_diff_request_id();
    state.diff_loading = Some(selected_id);
    state.diff_from_id = Some(from_id);
    state.diff_compare_to = to_id;
    state.diff_in_flight_request_id = Some(request_id);
    vec![HostEffect::QueueAction(AppAction::PreviewSnapshotDiff {
        snapshot_id: from_id,
        compare_to: to_id,
        request_id,
    })]
}

pub fn sort_snapshots_newest_first(snapshots: &mut [WorkspaceSnapshot]) {
    snapshots.sort_by(|a, b| {
        b.created_at_ms
            .cmp(&a.created_at_ms)
            .then_with(|| b.id.cmp(&a.id))
    });
}

pub fn selected_snapshot_id(
    state: &SnapshotsTimelineState,
    snapshots: &[WorkspaceSnapshot],
) -> Option<SnapshotId> {
    if snapshots.is_empty() {
        return state.selected_snapshot_id;
    }
    state
        .selected_snapshot_id
        .filter(|id| snapshots.iter().any(|s| s.id == *id))
        .or_else(|| snapshots.get(state.selected_row.min(snapshots.len() - 1)).map(|s| s.id))
}

pub fn sync_timeline_selection(
    state: &mut SnapshotsTimelineState,
    snapshots: &[WorkspaceSnapshot],
) {
    if snapshots.is_empty() {
        state.selected_row = 0;
        state.selected_snapshot_id = None;
        state.armed_action = None;
        state.invalidate_in_flight_diff();
        state.diff_viewport_height = None;
        state.diff_box_collapsed = false;
        state.clear_diff_preview();
        return;
    }
    let matched = state
        .selected_snapshot_id
        .and_then(|id| snapshots.iter().position(|s| s.id == id));
    let new_idx = matched.unwrap_or_else(|| state.selected_row.min(snapshots.len() - 1));
    let new_id = snapshots[new_idx].id;
    let selection_changed = state.selected_snapshot_id != Some(new_id);
    state.selected_row = new_idx;
    state.selected_snapshot_id = Some(new_id);
    if state
        .armed_action
        .as_ref()
        .is_some_and(|a| a.snapshot_id != new_id)
    {
        state.armed_action = None;
    }
    let expected = resolve_diff_pair(snapshots, new_id, state.diff_mode);
    let preview_mismatch = state
        .diff_preview
        .as_ref()
        .is_some_and(|d| expected != Some((d.snapshot_id, d.compare_to_snapshot_id)));
    let error_mismatch = state.diff_error.is_some() && expected != state.diff_error_pair;
    if selection_changed || preview_mismatch || error_mismatch || expected.is_none() {
        state.clear_diff_preview();
    }
    let loading_matches = match (state.diff_loading, expected) {
        (Some(load_id), Some((from_id, to_id))) => {
            load_id == new_id
                && state.diff_from_id == Some(from_id)
                && state.diff_compare_to == to_id
        }
        _ => false,
    };
    if !loading_matches {
        state.invalidate_in_flight_diff();
    }
}

pub fn move_row(
    state: &mut SnapshotsTimelineState,
    snapshots: &[WorkspaceSnapshot],
    target_row: usize,
) -> Vec<HostEffect> {
    if snapshots.is_empty() {
        state.selected_row = 0;
        state.selected_snapshot_id = None;
        state.armed_action = None;
        state.invalidate_in_flight_diff();
        state.diff_viewport_height = None;
        state.diff_box_collapsed = false;
        state.clear_diff_preview();
        return Vec::new();
    }
    let clamped = target_row.min(snapshots.len() - 1);
    let new_id = snapshots.get(clamped).map(|s| s.id);
    let changed = new_id != state.selected_snapshot_id;
    state.selected_row = clamped;
    state.selected_snapshot_id = new_id;
    state.ensure_selected_visible = true;
    let mut effects = Vec::new();
    if changed {
        state.armed_action = None;
        let expected = new_id.and_then(|id| resolve_diff_pair(snapshots, id, state.diff_mode));
        let preview_matches = match (state.diff_preview.as_ref(), expected) {
            (Some(d), Some((from_id, to_id))) => {
                d.snapshot_id == from_id && d.compare_to_snapshot_id == to_id
            }
            _ => false,
        };
        if !preview_matches {
            state.clear_diff_preview();
        }
        let loading_matches = match (state.diff_loading, new_id, expected) {
            (Some(load_id), Some(sel_id), Some((from_id, to_id))) => {
                load_id == sel_id
                    && state.diff_from_id == Some(from_id)
                    && state.diff_compare_to == to_id
            }
            _ => false,
        };
        if !loading_matches {
            state.invalidate_in_flight_diff();
        }
        if state.show_diff {
            effects.extend(request_diff_for_selection(state, snapshots));
        }
    }
    effects
}

pub fn toggle_diff(
    state: &mut SnapshotsTimelineState,
    snapshots: &[WorkspaceSnapshot],
) -> Vec<HostEffect> {
    if state.show_diff {
        state.show_diff = false;
        state.diff_scroll_y = 0;
        state.diff_max_scroll = 0;
        state.invalidate_in_flight_diff();
        state.diff_error = None;
        state.diff_error_pair = None;
        state.diff_viewport_height = None;
        state.diff_box_collapsed = false;
        return Vec::new();
    }
    if selected_snapshot_id(state, snapshots).is_none() {
        return vec![HostEffect::ShowNotice {
            kind: NoticeKind::Info,
            message: "No snapshot selected".to_string(),
            detail: None,
        }];
    }
    state.show_diff = true;
    state.diff_scroll_y = 0;
    request_diff_for_selection(state, snapshots)
}

pub fn arm_action(
    state: &mut SnapshotsTimelineState,
    snapshots: &[WorkspaceSnapshot],
    kind: ArmedSnapshotActionKind,
) -> Vec<HostEffect> {
    let Some(snapshot_id) = selected_snapshot_id(state, snapshots) else {
        return vec![HostEffect::ShowNotice {
            kind: NoticeKind::Info,
            message: "No snapshot selected".to_string(),
            detail: None,
        }];
    };
    state.armed_action = Some(ArmedSnapshotAction { snapshot_id, kind });
    let (notice_kind, msg) = match kind {
        ArmedSnapshotActionKind::RewindAndFork => (
            NoticeKind::Info,
            "Rewind & fork armed — press y to confirm or n/Esc to cancel",
        ),
        ArmedSnapshotActionKind::RestoreFilesOnly => (
            NoticeKind::Warning,
            "Restore files only armed — press y to confirm or n/Esc to cancel",
        ),
        ArmedSnapshotActionKind::RestoreWithConversation => (
            NoticeKind::Warning,
            "Restore files & conversation armed — press y to confirm or n/Esc to cancel",
        ),
    };
    vec![HostEffect::ShowNotice {
        kind: notice_kind,
        message: msg.to_string(),
        detail: None,
    }]
}

pub fn confirm_armed_action(state: &mut SnapshotsTimelineState) -> Vec<HostEffect> {
    let Some(armed) = state.armed_action.take() else {
        return Vec::new();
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
    vec![
        HostEffect::QueueAction(action),
        HostEffect::ShowNotice {
            kind: NoticeKind::Info,
            message: msg.to_string(),
            detail: None,
        },
    ]
}

pub fn handle_timeline_key(
    state: &mut SnapshotsTimelineState,
    snapshots: &[WorkspaceSnapshot],
    key: KeyEvent,
    host: &HostView<'_>,
) -> FeatureEventOutcome {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    let shift = key.modifiers.contains(KeyModifiers::SHIFT);
    let no_ctrl_alt = !ctrl && !alt;

    if (key.code == KeyCode::Esc && no_ctrl_alt)
        || (key.code == KeyCode::Char('n') && no_ctrl_alt && !shift)
    {
        let mut effects = Vec::new();
        if state.armed_action.take().is_some() {
            effects.push(HostEffect::ShowNotice {
                kind: NoticeKind::Info,
                message: "Snapshot action disarmed".to_string(),
                detail: None,
            });
        } else if key.code == KeyCode::Esc && host.has_pane_selection {
            effects.push(HostEffect::ClearPaneSelection);
        } else if state.show_diff {
            state.show_diff = false;
            state.diff_scroll_y = 0;
            state.diff_max_scroll = 0;
            state.invalidate_in_flight_diff();
            state.diff_error = None;
            state.diff_error_pair = None;
            state.diff_viewport_height = None;
            state.diff_box_collapsed = false;
        } else {
            effects.push(HostEffect::CloseSelf);
        }
        effects.push(HostEffect::SyncFocusOut);
        return FeatureEventOutcome::handled(effects);
    }

    if key.code == KeyCode::Char('q') && no_ctrl_alt && !shift {
        return FeatureEventOutcome::handled(vec![HostEffect::CloseSelf, HostEffect::SyncFocusOut]);
    }

    if !matches!((key.code, ctrl, alt, shift), (KeyCode::Char('y'), false, false, false)) {
        state.armed_action = None;
    }

    let mut effects = Vec::new();
    match (key.code, ctrl, alt, shift) {
        (KeyCode::PageUp, false, false, false) | (KeyCode::Char('u' | 'U'), true, false, _) => {
            state.scroll_up(host.half_page_lines);
        }
        (KeyCode::PageDown, false, false, false) | (KeyCode::Char('d' | 'D'), true, false, _) => {
            state.scroll_down(host.half_page_lines);
        }
        (KeyCode::Char('b' | 'B'), true, false, _) => {
            state.scroll_up(host.full_page_lines);
        }
        (KeyCode::Char('f' | 'F'), true, false, _) => {
            state.scroll_down(host.full_page_lines);
        }
        (KeyCode::Up, false, false, false) | (KeyCode::Char('k'), false, false, false) => {
            let target = state.selected_row.saturating_sub(1);
            effects.extend(move_row(state, snapshots, target));
        }
        (KeyCode::Down, false, false, false) | (KeyCode::Char('j'), false, false, false) => {
            let target = state.selected_row.saturating_add(1);
            effects.extend(move_row(state, snapshots, target));
        }
        (KeyCode::Home, false, false, false) => {
            effects.extend(move_row(state, snapshots, 0));
        }
        (KeyCode::End, false, false, false) => {
            let last = snapshots.len().saturating_sub(1);
            effects.extend(move_row(state, snapshots, last));
        }
        (KeyCode::Char('d'), false, false, false) => {
            effects.extend(toggle_diff(state, snapshots));
        }
        (KeyCode::Tab, false, false, _) | (KeyCode::BackTab, false, false, _) => {
            if snapshots.is_empty() || selected_snapshot_id(state, snapshots).is_none() {
                effects.push(HostEffect::ShowNotice {
                    kind: NoticeKind::Info,
                    message: "No snapshot selected".to_string(),
                    detail: None,
                });
            } else {
                state.diff_mode = match state.diff_mode {
                    SnapshotDiffMode::VsLive => SnapshotDiffMode::VsPrevious,
                    SnapshotDiffMode::VsPrevious => SnapshotDiffMode::VsLive,
                };
                state.show_diff = true;
                state.clear_diff_preview();
                state.invalidate_in_flight_diff();
                effects.extend(request_diff_for_selection(state, snapshots));
            }
        }
        (KeyCode::Char('p'), false, false, false) => {
            let toggle = selected_snapshot_id(state, snapshots).and_then(|sid| {
                let cur_pinned = snapshots.iter().find(|s| s.id == sid).map(|s| s.pinned)?;
                Some((state.thread_id.clone(), sid, !cur_pinned))
            });
            if let Some((thread_id, snapshot_id, pinned)) = toggle {
                effects.push(HostEffect::QueueAction(AppAction::SetSnapshotPinned {
                    thread_id,
                    snapshot_id,
                    pinned,
                }));
                effects.push(HostEffect::ShowNotice {
                    kind: NoticeKind::Info,
                    message: "Updating checkpoint pin...".to_string(),
                    detail: None,
                });
            } else {
                effects.push(HostEffect::ShowNotice {
                    kind: NoticeKind::Info,
                    message: "No snapshot selected".to_string(),
                    detail: None,
                });
            }
        }
        (KeyCode::Char('f'), false, false, false) | (KeyCode::Enter, false, false, false) => {
            effects.extend(arm_action(
                state,
                snapshots,
                ArmedSnapshotActionKind::RewindAndFork,
            ));
        }
        (KeyCode::Char('r'), false, false, false) => {
            effects.extend(arm_action(
                state,
                snapshots,
                ArmedSnapshotActionKind::RestoreFilesOnly,
            ));
        }
        (KeyCode::Char('R'), false, false, _) => {
            effects.extend(arm_action(
                state,
                snapshots,
                ArmedSnapshotActionKind::RestoreWithConversation,
            ));
        }
        (KeyCode::Char('s'), false, false, false) => {
            effects.push(HostEffect::QueueAction(AppAction::CreateSnapshot {
                thread_id: state.thread_id.clone(),
                label: None,
                pinned: true,
            }));
            effects.push(HostEffect::ShowNotice {
                kind: NoticeKind::Info,
                message: "Saving checkpoint...".to_string(),
                detail: None,
            });
        }
        (KeyCode::Char('y'), false, false, false) => {
            effects.extend(confirm_armed_action(state));
        }
        _ => {
            if no_ctrl_alt && matches!(key.code, KeyCode::Char(_)) {
                effects.push(HostEffect::ShowNotice {
                    kind: NoticeKind::Warning,
                    message: "Snapshots timeline is read-only — press Esc to return".to_string(),
                    detail: None,
                });
            }
        }
    }
    effects.push(HostEffect::SyncFocusOut);
    FeatureEventOutcome::handled(effects)
}

pub fn handle_timeline_press(
    state: &mut SnapshotsTimelineState,
    snapshots: &[WorkspaceSnapshot],
    pos: Position,
) -> FeatureEventOutcome {
    let Some(hit_id) = state
        .hit_map
        .iter()
        .find(|h| h.screen_y == pos.y)
        .map(|h| h.snapshot_id)
    else {
        return FeatureEventOutcome::with_effect(HostEffect::ClearPaneSelection);
    };
    let is_double_click = state.last_clicked_id.is_some_and(|(prev_id, prev_at)| {
        prev_id == hit_id && prev_at.elapsed() <= SNAPSHOT_DOUBLE_CLICK_WINDOW
    });
    let mut effects = Vec::new();
    if let Some(row) = snapshots.iter().position(|s| s.id == hit_id) {
        effects.extend(move_row(state, snapshots, row));
    }
    state.last_clicked_id = Some((hit_id, Instant::now()));
    if is_double_click {
        effects.extend(toggle_diff(state, snapshots));
    }
    FeatureEventOutcome::handled(effects)
}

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

    fn on_key(&mut self, key: KeyEvent, host: &HostView<'_>) -> FeatureEventOutcome {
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
            MouseEventKind::Down(MouseButton::Left) => {
                handle_timeline_press(state, &self.snapshots, Position::new(mouse.column, mouse.row))
            }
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
