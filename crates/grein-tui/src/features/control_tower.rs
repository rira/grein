use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Rect};
use ratatui::widgets::Borders;
use ratatui::Frame;

use crate::app::tower_rows::{
    TowerFilter, TowerHitRow, TowerPermissionMode, TowerPhaseTone, TowerRow, TowerScope,
    TowerSnapshot,
};
use crate::app::AppAction;
use crate::engine_port::{PermissionDecisionPayload, PermissionDecisionScope};
use crate::render::tower_pane::{render_control_tower_with_snapshot, TowerViewInput};

use super::spi::{
    FeatureCommandSpec, FeatureDescriptor, FeatureEventOutcome, FeatureId, FeatureKeybindSpec,
    FeatureKind, HostEffect, HostView, KeyScope, NoticeKind, StageFeatureComponent,
};

pub const TOWER_APPROVAL_GRACE: Duration = Duration::from_millis(300);
pub const TOWER_DOUBLE_CLICK_WINDOW: Duration = Duration::from_millis(500);

pub static CONTROL_TOWER_DESCRIPTOR: FeatureDescriptor = FeatureDescriptor {
    id: FeatureId::ControlTower,
    slug: "tower",
    name: "Control Tower",
    description: "Fleet Control Tower dashboard stage view",
    kind: FeatureKind::StageView,
    commands: &[FeatureCommandSpec {
        name: "tower",
        aliases: &["dashboard", "fleet"],
        description: "Toggle fleet Control Tower dashboard",
    }],
    keybinds: &[
        FeatureKeybindSpec {
            action_id: "move_up",
            scope: KeyScope::FeatureView(FeatureId::ControlTower),
            default_chords: &["k", "up"],
            description: "Select previous thread row",
        },
        FeatureKeybindSpec {
            action_id: "move_down",
            scope: KeyScope::FeatureView(FeatureId::ControlTower),
            default_chords: &["j", "down"],
            description: "Select next thread row",
        },
        FeatureKeybindSpec {
            action_id: "jump_top",
            scope: KeyScope::FeatureView(FeatureId::ControlTower),
            default_chords: &["home"],
            description: "Jump to first row",
        },
        FeatureKeybindSpec {
            action_id: "jump_bottom",
            scope: KeyScope::FeatureView(FeatureId::ControlTower),
            default_chords: &["end"],
            description: "Jump to last row",
        },
        FeatureKeybindSpec {
            action_id: "scroll_half_up",
            scope: KeyScope::FeatureView(FeatureId::ControlTower),
            default_chords: &["pageup", "ctrl+u"],
            description: "Scroll half-page up",
        },
        FeatureKeybindSpec {
            action_id: "scroll_half_down",
            scope: KeyScope::FeatureView(FeatureId::ControlTower),
            default_chords: &["pagedown", "ctrl+d"],
            description: "Scroll half-page down",
        },
        FeatureKeybindSpec {
            action_id: "scroll_page_up",
            scope: KeyScope::FeatureView(FeatureId::ControlTower),
            default_chords: &["ctrl+b"],
            description: "Scroll full page up",
        },
        FeatureKeybindSpec {
            action_id: "scroll_page_down",
            scope: KeyScope::FeatureView(FeatureId::ControlTower),
            default_chords: &["ctrl+f"],
            description: "Scroll full page down",
        },
        FeatureKeybindSpec {
            action_id: "jump_thread",
            scope: KeyScope::FeatureView(FeatureId::ControlTower),
            default_chords: &["enter"],
            description: "Jump to selected thread",
        },
        FeatureKeybindSpec {
            action_id: "approve_once",
            scope: KeyScope::FeatureView(FeatureId::ControlTower),
            default_chords: &["y"],
            description: "Allow pending permission once",
        },
        FeatureKeybindSpec {
            action_id: "approve_session",
            scope: KeyScope::FeatureView(FeatureId::ControlTower),
            default_chords: &["a", "s"],
            description: "Allow pending permission for session",
        },
        FeatureKeybindSpec {
            action_id: "deny_permission",
            scope: KeyScope::FeatureView(FeatureId::ControlTower),
            default_chords: &["n"],
            description: "Deny pending permission",
        },
        FeatureKeybindSpec {
            action_id: "open_trace",
            scope: KeyScope::FeatureView(FeatureId::ControlTower),
            default_chords: &["t"],
            description: "Open execution trace for selected thread",
        },
        FeatureKeybindSpec {
            action_id: "open_diff",
            scope: KeyScope::FeatureView(FeatureId::ControlTower),
            default_chords: &["d"],
            description: "Open worktree diff for selected thread",
        },
        FeatureKeybindSpec {
            action_id: "toggle_pin",
            scope: KeyScope::FeatureView(FeatureId::ControlTower),
            default_chords: &["p"],
            description: "Pin or unpin selected thread in split view",
        },
        FeatureKeybindSpec {
            action_id: "cancel_turn",
            scope: KeyScope::FeatureView(FeatureId::ControlTower),
            default_chords: &["x"],
            description: "Cancel active or queued turn on selected thread",
        },
        FeatureKeybindSpec {
            action_id: "cycle_filter",
            scope: KeyScope::FeatureView(FeatureId::ControlTower),
            default_chords: &["f"],
            description: "Cycle Control Tower filter",
        },
        FeatureKeybindSpec {
            action_id: "toggle_scope",
            scope: KeyScope::FeatureView(FeatureId::ControlTower),
            default_chords: &["g"],
            description: "Toggle workspace or group scope",
        },
        FeatureKeybindSpec {
            action_id: "refresh_stats",
            scope: KeyScope::FeatureView(FeatureId::ControlTower),
            default_chords: &["r"],
            description: "Refresh worktree diff stats",
        },
        FeatureKeybindSpec {
            action_id: "close",
            scope: KeyScope::FeatureView(FeatureId::ControlTower),
            default_chords: &["q", "c", "esc"],
            description: "Disarm approval, clear selection, or close Control Tower",
        },
    ],
};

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TowerControlIntent {
    None,
    JumpToThread(String),
    OpenTrace(String),
    OpenWorktreeDiff(String),
    TogglePin(String),
    CancelTurn(Box<TowerRow>),
    FilterChanged,
    ScopeChanged,
    RequestGroupScope {
        selected_thread_id: Option<String>,
    },
    ResolvePermission {
        request_id: String,
        thread_id: String,
        mode: TowerPermissionMode,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TowerDispatchResult {
    pub outcome: FeatureEventOutcome,
    pub intent: TowerControlIntent,
}

impl TowerDispatchResult {
    fn handled(effects: Vec<HostEffect>, intent: TowerControlIntent) -> Self {
        Self {
            outcome: FeatureEventOutcome::handled(effects),
            intent,
        }
    }

    fn sync_focus(intent: TowerControlIntent) -> Self {
        Self::handled(vec![HostEffect::SyncFocusOut], intent)
    }

    fn unhandled() -> Self {
        Self {
            outcome: FeatureEventOutcome::unhandled(),
            intent: TowerControlIntent::None,
        }
    }
}

pub fn format_tower_permission_preview(description: &str, tool_name: Option<&str>) -> String {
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

pub fn filter_tower_snapshot(base: &TowerSnapshot, filter: TowerFilter) -> TowerSnapshot {
    if filter == TowerFilter::All {
        return base.clone();
    }
    TowerSnapshot {
        rows: base
            .rows
            .iter()
            .filter(|r| filter.matches(r.phase_tone))
            .cloned()
            .collect(),
        ..base.clone()
    }
}

pub fn expire_selection_grace(state: &mut ControlTowerState) {
    state.selected_at = Instant::now() - TOWER_APPROVAL_GRACE - Duration::from_millis(50);
}

pub fn apply_tower_layout(
    state: &mut ControlTowerState,
    max_scroll: Option<usize>,
    scroll_y: usize,
    hit_map: Vec<TowerHitRow>,
) {
    let Some(max_scroll) = max_scroll else {
        return;
    };
    state.max_scroll = max_scroll;
    state.scroll_y = scroll_y.min(max_scroll);
    state.hit_map = hit_map;
    state.ensure_selected_visible = false;
}

pub fn sync_tower_selection(state: &mut ControlTowerState, snapshot: &TowerSnapshot) {
    if snapshot.rows.is_empty() {
        state.selected_row = 0;
        state.selected_thread_id = None;
        state.armed_protected_approval = None;
        return;
    }

    let matched_idx = state
        .selected_thread_id
        .as_deref()
        .and_then(|tid| snapshot.rows.iter().position(|r| r.thread_id == tid));
    let new_idx = matched_idx.unwrap_or_else(|| state.selected_row.min(snapshot.rows.len() - 1));
    let new_tid = snapshot.rows[new_idx].thread_id.clone();
    let changed = state.selected_thread_id.as_deref() != Some(new_tid.as_str());

    state.selected_row = new_idx;
    state.selected_thread_id = Some(new_tid);
    if changed {
        state.selected_at = Instant::now();
        state.armed_protected_approval = None;
    } else if let Some(ref armed) = state.armed_protected_approval {
        let still_matches = snapshot.rows[new_idx]
            .pending_permission
            .as_ref()
            .is_some_and(|p| p.request_id == armed.request_id);
        if !still_matches {
            state.armed_protected_approval = None;
        }
    }
}

pub fn move_tower_selection(
    state: &mut ControlTowerState,
    snapshot: &TowerSnapshot,
    target_idx: usize,
) {
    if snapshot.rows.is_empty() {
        state.selected_row = 0;
        state.selected_thread_id = None;
        state.armed_protected_approval = None;
        return;
    }
    let clamped = target_idx.min(snapshot.rows.len() - 1);
    let new_tid = snapshot.rows[clamped].thread_id.clone();
    let changed = state.selected_thread_id.as_deref() != Some(new_tid.as_str());
    state.selected_row = clamped;
    state.selected_thread_id = Some(new_tid);
    state.ensure_selected_visible = true;
    if changed {
        state.selected_at = Instant::now();
        state.armed_protected_approval = None;
    }
}

pub fn current_selected_row<'a>(
    state: &mut ControlTowerState,
    snapshot: &'a TowerSnapshot,
) -> Option<&'a TowerRow> {
    sync_tower_selection(state, snapshot);
    snapshot.rows.get(state.selected_row)
}

pub fn handle_tower_permission_key(
    state: &mut ControlTowerState,
    snapshot: &TowerSnapshot,
    mode: TowerPermissionMode,
) -> TowerDispatchResult {
    let Some(row) = current_selected_row(state, snapshot).cloned() else {
        return TowerDispatchResult::sync_focus(TowerControlIntent::None);
    };
    let Some(perm) = row.pending_permission.clone() else {
        return TowerDispatchResult::sync_focus(TowerControlIntent::None);
    };

    if state.selected_at.elapsed() < TOWER_APPROVAL_GRACE {
        let notice = if mode == TowerPermissionMode::Deny {
            "Hold a moment before denying background permission"
        } else {
            "Hold a moment before approving background permission"
        };
        return TowerDispatchResult::handled(
            vec![
                HostEffect::ShowNotice {
                    kind: NoticeKind::Warning,
                    message: notice.to_string(),
                    detail: None,
                },
                HostEffect::SyncFocusOut,
            ],
            TowerControlIntent::None,
        );
    }

    if mode == TowerPermissionMode::Deny {
        state.armed_protected_approval = None;
        return TowerDispatchResult::sync_focus(TowerControlIntent::ResolvePermission {
            request_id: perm.request_id,
            thread_id: row.thread_id,
            mode,
        });
    }

    if row.profile_prompt_on_enter {
        let already_armed = state
            .armed_protected_approval
            .as_ref()
            .is_some_and(|armed| armed.request_id == perm.request_id && armed.mode == mode);
        if !already_armed {
            let label = row
                .profile_badge
                .as_deref()
                .filter(|b| !b.is_empty())
                .unwrap_or("protected")
                .to_string();
            state.armed_protected_approval = Some(ArmedProtectedApproval {
                request_id: perm.request_id,
                thread_id: row.thread_id,
                mode,
                profile_badge: row.profile_badge,
                tool_name: perm.tool_name,
                armed_at: Instant::now(),
            });
            return TowerDispatchResult::handled(
                vec![
                    HostEffect::ShowNotice {
                        kind: NoticeKind::Warning,
                        message: format!(
                            "Armed [{label}] approval — press again to confirm or Esc to disarm"
                        ),
                        detail: None,
                    },
                    HostEffect::SyncFocusOut,
                ],
                TowerControlIntent::None,
            );
        }
    }

    state.armed_protected_approval = None;
    TowerDispatchResult::sync_focus(TowerControlIntent::ResolvePermission {
        request_id: perm.request_id,
        thread_id: row.thread_id,
        mode,
    })
}

pub fn handle_tower_key_with_intent(
    state: &mut ControlTowerState,
    snapshot: &TowerSnapshot,
    key: KeyEvent,
    host: &HostView<'_>,
) -> TowerDispatchResult {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    let shift = key.modifiers.contains(KeyModifiers::SHIFT);
    let no_ctrl_alt = !ctrl && !alt;

    if key.code == KeyCode::Esc && no_ctrl_alt {
        let primary = if state.armed_protected_approval.take().is_some() {
            HostEffect::ShowNotice {
                kind: NoticeKind::Info,
                message: "Approval disarmed".to_string(),
                detail: None,
            }
        } else if host.has_pane_selection {
            HostEffect::ClearPaneSelection
        } else {
            HostEffect::CloseSelf
        };
        return TowerDispatchResult::handled(
            vec![primary, HostEffect::SyncFocusOut],
            TowerControlIntent::None,
        );
    }

    if (key.code == KeyCode::Char('q') || key.code == KeyCode::Char('c')) && no_ctrl_alt && !shift {
        return TowerDispatchResult::handled(
            vec![HostEffect::CloseSelf, HostEffect::SyncFocusOut],
            TowerControlIntent::None,
        );
    }

    match (key.code, ctrl, alt, shift) {
        (KeyCode::PageUp, false, false, false) | (KeyCode::Char('u' | 'U'), true, false, _) => {
            state.scroll_up(host.half_page_lines);
            TowerDispatchResult::sync_focus(TowerControlIntent::None)
        }
        (KeyCode::PageDown, false, false, false) | (KeyCode::Char('d' | 'D'), true, false, _) => {
            state.scroll_down(host.half_page_lines);
            TowerDispatchResult::sync_focus(TowerControlIntent::None)
        }
        (KeyCode::Char('b' | 'B'), true, false, _) => {
            state.scroll_up(host.full_page_lines);
            TowerDispatchResult::sync_focus(TowerControlIntent::None)
        }
        (KeyCode::Char('f' | 'F'), true, false, _) => {
            state.scroll_down(host.full_page_lines);
            TowerDispatchResult::sync_focus(TowerControlIntent::None)
        }
        (KeyCode::Up, false, false, false) | (KeyCode::Char('k'), false, false, false) => {
            sync_tower_selection(state, snapshot);
            let target = state.selected_row.saturating_sub(1);
            move_tower_selection(state, snapshot, target);
            TowerDispatchResult::sync_focus(TowerControlIntent::None)
        }
        (KeyCode::Down, false, false, false) | (KeyCode::Char('j'), false, false, false) => {
            sync_tower_selection(state, snapshot);
            let max_idx = snapshot.rows.len().saturating_sub(1);
            let target = state.selected_row.saturating_add(1).min(max_idx);
            move_tower_selection(state, snapshot, target);
            TowerDispatchResult::sync_focus(TowerControlIntent::None)
        }
        (KeyCode::Home, false, false, false) => {
            move_tower_selection(state, snapshot, 0);
            TowerDispatchResult::sync_focus(TowerControlIntent::None)
        }
        (KeyCode::End, false, false, false) => {
            sync_tower_selection(state, snapshot);
            if !snapshot.rows.is_empty() {
                move_tower_selection(state, snapshot, snapshot.rows.len() - 1);
            }
            TowerDispatchResult::sync_focus(TowerControlIntent::None)
        }
        (KeyCode::Enter, false, false, false) => {
            let intent = current_selected_row(state, snapshot)
                .map(|row| TowerControlIntent::JumpToThread(row.thread_id.clone()))
                .unwrap_or(TowerControlIntent::None);
            TowerDispatchResult::handled(Vec::new(), intent)
        }
        (KeyCode::Char('y'), false, false, false) => {
            handle_tower_permission_key(state, snapshot, TowerPermissionMode::AllowOnce)
        }
        (KeyCode::Char('a') | KeyCode::Char('s'), false, false, false) => {
            handle_tower_permission_key(state, snapshot, TowerPermissionMode::AllowSession)
        }
        (KeyCode::Char('n'), false, false, false) => {
            handle_tower_permission_key(state, snapshot, TowerPermissionMode::Deny)
        }
        (KeyCode::Char('t'), false, false, false) => {
            let intent = current_selected_row(state, snapshot)
                .map(|row| TowerControlIntent::OpenTrace(row.thread_id.clone()))
                .unwrap_or(TowerControlIntent::None);
            TowerDispatchResult::handled(Vec::new(), intent)
        }
        (KeyCode::Char('d'), false, false, false) => {
            let intent = current_selected_row(state, snapshot)
                .map(|row| TowerControlIntent::OpenWorktreeDiff(row.thread_id.clone()))
                .unwrap_or(TowerControlIntent::None);
            TowerDispatchResult::handled(Vec::new(), intent)
        }
        (KeyCode::Char('p'), false, false, false) => {
            if let Some(row) = current_selected_row(state, snapshot) {
                TowerDispatchResult::handled(
                    Vec::new(),
                    TowerControlIntent::TogglePin(row.thread_id.clone()),
                )
            } else {
                TowerDispatchResult::handled(Vec::new(), TowerControlIntent::None)
            }
        }
        (KeyCode::Char('x'), false, false, false) => {
            let intent = current_selected_row(state, snapshot)
                .cloned()
                .map(|row| TowerControlIntent::CancelTurn(Box::new(row)))
                .unwrap_or(TowerControlIntent::None);
            TowerDispatchResult::sync_focus(intent)
        }
        (KeyCode::Char('f'), false, false, false) => {
            state.filter = state.filter.next();
            state.armed_protected_approval = None;
            state.ensure_selected_visible = true;
            state.scroll_y = 0;
            TowerDispatchResult::sync_focus(TowerControlIntent::FilterChanged)
        }
        (KeyCode::Char('g'), false, false, false) => {
            let selected_thread_id =
                current_selected_row(state, snapshot).map(|r| r.thread_id.clone());
            match state.scope {
                TowerScope::Group(_) => {
                    state.scope = TowerScope::Workspace;
                    state.armed_protected_approval = None;
                    state.ensure_selected_visible = true;
                    state.scroll_y = 0;
                    TowerDispatchResult::sync_focus(TowerControlIntent::ScopeChanged)
                }
                TowerScope::Workspace => TowerDispatchResult::sync_focus(
                    TowerControlIntent::RequestGroupScope { selected_thread_id },
                ),
            }
        }
        (KeyCode::Char('r'), false, false, false) => TowerDispatchResult::handled(
            vec![
                HostEffect::QueueAction(AppAction::FetchWorktreeDiffStats { thread_ids: None }),
                HostEffect::ShowNotice {
                    kind: NoticeKind::Info,
                    message: "Refreshing worktree diff stats...".to_string(),
                    detail: None,
                },
                HostEffect::SyncFocusOut,
            ],
            TowerControlIntent::None,
        ),
        _ => TowerDispatchResult::unhandled(),
    }
}

pub fn handle_tower_press_with_intent(
    state: &mut ControlTowerState,
    snapshot: &TowerSnapshot,
    pos: Position,
) -> TowerDispatchResult {
    let Some(hit_tid) = state
        .hit_map
        .iter()
        .find(|h| h.screen_y == pos.y)
        .map(|h| h.thread_id.clone())
    else {
        return TowerDispatchResult::handled(
            vec![HostEffect::ClearPaneSelection],
            TowerControlIntent::None,
        );
    };

    sync_tower_selection(state, snapshot);
    let Some(row_idx) = snapshot.rows.iter().position(|r| r.thread_id == hit_tid) else {
        return TowerDispatchResult::handled(Vec::new(), TowerControlIntent::None);
    };

    let is_double_click = state
        .last_clicked_row
        .as_ref()
        .is_some_and(|(prev_tid, prev_at)| {
            prev_tid == &hit_tid && prev_at.elapsed() <= TOWER_DOUBLE_CLICK_WINDOW
        });

    move_tower_selection(state, snapshot, row_idx);
    state.last_clicked_row = Some((hit_tid.clone(), Instant::now()));

    let intent = if is_double_click {
        TowerControlIntent::JumpToThread(hit_tid)
    } else {
        TowerControlIntent::None
    };
    TowerDispatchResult::handled(Vec::new(), intent)
}

#[derive(Debug, Default)]
pub struct ControlTowerFeature {
    state: Option<ControlTowerState>,
    base_snapshot: TowerSnapshot,
    group_label: Option<String>,
    group_scope_id: Option<String>,
    slot_badge: Option<String>,
}

impl ControlTowerFeature {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn open(&mut self, scope: TowerScope) {
        let mut state = ControlTowerState::new(scope);
        let snap = filter_tower_snapshot(&self.base_snapshot, state.filter);
        sync_tower_selection(&mut state, &snap);
        self.state = Some(state);
    }

    pub fn set_snapshot(&mut self, snapshot: TowerSnapshot) {
        self.base_snapshot = snapshot;
        if let Some(ref mut state) = self.state {
            let filtered = filter_tower_snapshot(&self.base_snapshot, state.filter);
            sync_tower_selection(state, &filtered);
        }
    }

    pub fn set_group_label(&mut self, label: Option<String>) {
        self.group_label = label;
    }

    pub fn set_group_scope_id(&mut self, group_id: Option<String>) {
        self.group_scope_id = group_id;
    }

    pub fn set_slot_badge(&mut self, badge: Option<String>) {
        self.slot_badge = badge;
    }

    pub fn snapshot(&self) -> TowerSnapshot {
        match self.state.as_ref() {
            Some(state) => filter_tower_snapshot(&self.base_snapshot, state.filter),
            None => self.base_snapshot.clone(),
        }
    }

    pub fn apply_layout(
        &mut self,
        max_scroll: Option<usize>,
        scroll_y: usize,
        hit_map: Vec<TowerHitRow>,
    ) {
        if let Some(ref mut state) = self.state {
            apply_tower_layout(state, max_scroll, scroll_y, hit_map);
        }
    }

    pub fn expire_selection_grace_for_test(&mut self) {
        if let Some(ref mut state) = self.state {
            expire_selection_grace(state);
        }
    }

    pub fn state(&self) -> Option<&ControlTowerState> {
        self.state.as_ref()
    }

    pub fn state_mut(&mut self) -> Option<&mut ControlTowerState> {
        self.state.as_mut()
    }

    fn resolve_permission_in_snapshot(&mut self, request_id: &str) {
        if let Some(row) = self
            .base_snapshot
            .rows
            .iter_mut()
            .find(|r| r.pending_permission.as_ref().is_some_and(|p| p.request_id == request_id))
        {
            row.pending_permission = None;
            if matches!(row.phase_tone, TowerPhaseTone::Attention | TowerPhaseTone::Error) {
                self.base_snapshot.attention_count =
                    self.base_snapshot.attention_count.saturating_sub(1);
                self.base_snapshot.idle_count = self.base_snapshot.idle_count.saturating_add(1);
            }
            row.urgency_rank = 4;
            row.phase_tone = TowerPhaseTone::Idle;
            row.phase_label = if row.is_terminal {
                "shell".to_string()
            } else {
                "idle".to_string()
            };
        }
        self.base_snapshot.rows.sort_by(|a, b| {
            a.urgency_rank
                .cmp(&b.urgency_rank)
                .then_with(|| b.is_active.cmp(&a.is_active))
                .then_with(|| (b.diff_dirty > 0).cmp(&(a.diff_dirty > 0)))
                .then_with(|| a.title.cmp(&b.title))
                .then_with(|| a.thread_id.cmp(&b.thread_id))
        });
    }

    fn finalize_dispatch(&mut self, dispatch: TowerDispatchResult) -> FeatureEventOutcome {
        let mut effects = dispatch.outcome.effects;
        match dispatch.intent {
            TowerControlIntent::None => {}
            TowerControlIntent::JumpToThread(thread_id)
            | TowerControlIntent::OpenWorktreeDiff(thread_id) => {
                effects.push(HostEffect::SwitchThread(thread_id));
            }
            TowerControlIntent::OpenTrace(thread_id) => {
                let is_terminal = self
                    .base_snapshot
                    .rows
                    .iter()
                    .find(|r| r.thread_id == thread_id)
                    .is_some_and(|r| r.is_terminal);
                if is_terminal {
                    effects.push(HostEffect::ShowNotice {
                        kind: NoticeKind::Info,
                        message: "Execution trace is only available for agent threads".to_string(),
                        detail: None,
                    });
                } else {
                    effects.push(HostEffect::OpenFeature(FeatureId::TraceInspector));
                }
            }
            TowerControlIntent::TogglePin(thread_id) => {
                if let Some(row) = self
                    .base_snapshot
                    .rows
                    .iter_mut()
                    .find(|r| r.thread_id == thread_id)
                {
                    row.is_pinned = !row.is_pinned;
                }
                effects.push(HostEffect::SyncFocusOut);
            }
            TowerControlIntent::CancelTurn(row) => {
                if !row.is_terminal {
                    if matches!(row.phase_tone, TowerPhaseTone::Active | TowerPhaseTone::Attention)
                        || row.queued_turns > 0
                    {
                        effects.push(HostEffect::ShowNotice {
                            kind: NoticeKind::Warning,
                            message: format!("Cancelling [{}]", row.title),
                            detail: None,
                        });
                    }
                    effects.push(HostEffect::QueueAction(AppAction::CancelTurn {
                        thread_id: row.thread_id,
                    }));
                }
            }
            TowerControlIntent::FilterChanged | TowerControlIntent::ScopeChanged => {
                let snap = self.snapshot();
                if let Some(ref mut state) = self.state {
                    sync_tower_selection(state, &snap);
                }
            }
            TowerControlIntent::RequestGroupScope { .. } => {
                if let Some(gid) = self.group_scope_id.clone() {
                    if let Some(ref mut state) = self.state {
                        state.scope = TowerScope::Group(gid);
                        state.armed_protected_approval = None;
                        state.ensure_selected_visible = true;
                        state.scroll_y = 0;
                    }
                    let snap = self.snapshot();
                    if let Some(ref mut state) = self.state {
                        sync_tower_selection(state, &snap);
                    }
                } else {
                    effects.push(HostEffect::ShowNotice {
                        kind: NoticeKind::Info,
                        message: "No parent group for selected thread".to_string(),
                        detail: None,
                    });
                }
            }
            TowerControlIntent::ResolvePermission {
                request_id,
                thread_id: _,
                mode,
            } => {
                let (allow, scope) = match mode {
                    TowerPermissionMode::AllowOnce => (true, Some(PermissionDecisionScope::Once)),
                    TowerPermissionMode::AllowSession => {
                        (true, Some(PermissionDecisionScope::Always))
                    }
                    TowerPermissionMode::AllowThread => {
                        (true, Some(PermissionDecisionScope::Thread))
                    }
                    TowerPermissionMode::Deny => (false, Some(PermissionDecisionScope::Once)),
                };
                effects.push(HostEffect::QueueAction(AppAction::ResolvePermissionDecision(
                    PermissionDecisionPayload::with_option(&request_id, allow, None, scope),
                )));
                self.resolve_permission_in_snapshot(&request_id);
                let snap = self.snapshot();
                if let Some(ref mut state) = self.state {
                    sync_tower_selection(state, &snap);
                }
            }
        }

        if effects
            .iter()
            .any(|effect| matches!(effect, HostEffect::CloseSelf))
        {
            self.state = None;
        }
        FeatureEventOutcome {
            handled: dispatch.outcome.handled,
            effects,
        }
    }
}

impl StageFeatureComponent for ControlTowerFeature {
    fn descriptor(&self) -> &'static FeatureDescriptor {
        &CONTROL_TOWER_DESCRIPTOR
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
        let Some(filter) = self.state.as_ref().map(|s| s.filter) else {
            return FeatureEventOutcome::unhandled();
        };
        let snapshot = filter_tower_snapshot(&self.base_snapshot, filter);
        let dispatch = {
            let Some(ref mut state) = self.state else {
                return FeatureEventOutcome::unhandled();
            };
            handle_tower_key_with_intent(state, &snapshot, key, host)
        };
        self.finalize_dispatch(dispatch)
    }

    fn on_mouse(&mut self, mouse: MouseEvent, _host: &HostView<'_>) -> FeatureEventOutcome {
        let Some(filter) = self.state.as_ref().map(|s| s.filter) else {
            return FeatureEventOutcome::unhandled();
        };
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                let snapshot = filter_tower_snapshot(&self.base_snapshot, filter);
                let dispatch = {
                    let Some(ref mut state) = self.state else {
                        return FeatureEventOutcome::unhandled();
                    };
                    handle_tower_press_with_intent(
                        state,
                        &snapshot,
                        Position::new(mouse.column, mouse.row),
                    )
                };
                self.finalize_dispatch(dispatch)
            }
            MouseEventKind::ScrollUp => {
                if let Some(ref mut state) = self.state {
                    state.scroll_up(3);
                }
                FeatureEventOutcome::handled_empty()
            }
            MouseEventKind::ScrollDown => {
                if let Some(ref mut state) = self.state {
                    state.scroll_down(3);
                }
                FeatureEventOutcome::handled_empty()
            }
            _ => FeatureEventOutcome::unhandled(),
        }
    }

    fn render(&mut self, f: &mut Frame<'_>, area: Rect, host: &HostView<'_>) {
        let Some(ref mut state) = self.state else {
            return;
        };
        let snapshot = filter_tower_snapshot(&self.base_snapshot, state.filter);
        sync_tower_selection(state, &snapshot);
        let selected_row = state
            .selected_thread_id
            .as_deref()
            .and_then(|tid| snapshot.rows.iter().position(|r| r.thread_id == tid))
            .unwrap_or_else(|| {
                state
                    .selected_row
                    .min(snapshot.rows.len().saturating_sub(1))
            });
        let scope_label = match &state.scope {
            TowerScope::Workspace => "Workspace".to_string(),
            TowerScope::Group(gid) => self
                .group_label
                .as_deref()
                .map(|lbl| format!("Group: {lbl}"))
                .unwrap_or_else(|| format!("Group: {gid}")),
        };
        let pane_focused = !host.is_split || host.stage_focused;
        let res = render_control_tower_with_snapshot(
            f,
            area,
            &snapshot,
            &TowerViewInput {
                scope_label: &scope_label,
                filter: state.filter,
                selected_row,
                armed_protected_approval: state.armed_protected_approval.as_ref(),
                scroll_y: state.scroll_y,
                ensure_selected_visible: state.ensure_selected_visible,
                borders: Borders::ALL,
                pane_focused,
                slot_badge: self.slot_badge.as_deref(),
            },
            host.theme,
        );
        if res.inner_rect.is_some() {
            apply_tower_layout(state, Some(res.max_scroll), res.scroll_y, res.hit_map);
        }
    }
}
