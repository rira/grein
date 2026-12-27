use std::time::Instant;

use crate::app::tower_rows::{
    TowerFilter, TowerHitRow, TowerPermissionMode, TowerRow, TowerSnapshot,
};
use crate::features::spi::{HostEffect, NoticeKind};

use super::{
    ArmedProtectedApproval, ControlTowerState, TowerControlIntent, TowerDispatchResult,
    TOWER_APPROVAL_GRACE,
};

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
        return TowerSnapshot {
            hidden_quiet_count: 0,
            ..base.clone()
        };
    }
    if filter == TowerFilter::Recent {
        let mut hidden_quiet_count = 0usize;
        let rows = base
            .rows
            .iter()
            .filter(|r| {
                if r.is_visible_in_recent() {
                    true
                } else {
                    hidden_quiet_count += 1;
                    false
                }
            })
            .cloned()
            .collect();
        return TowerSnapshot {
            rows,
            hidden_quiet_count,
            ..base.clone()
        };
    }
    TowerSnapshot {
        rows: base
            .rows
            .iter()
            .filter(|r| filter.matches(r.phase_tone))
            .cloned()
            .collect(),
        hidden_quiet_count: 0,
        ..base.clone()
    }
}

pub fn expire_selection_grace(state: &mut ControlTowerState) {
    state.selected_at =
        Instant::now() - TOWER_APPROVAL_GRACE - std::time::Duration::from_millis(50);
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
