use std::collections::HashMap;
use std::time::Instant;

use crate::app::tower_inbox::{
    is_http_or_https_url, sanitize_target_for_notice, TowerInboxRow, TowerRowKey,
};
use crate::app::tower_rows::{
    TowerFilter, TowerHitRow, TowerPermissionMode, TowerRow, TowerSnapshot,
};
use crate::app::AppAction;
use crate::features::spi::{HostEffect, NoticeKind};
use crate::link_opener::{prepare_link_target, ValidatedLinkTarget};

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

fn filter_recent_rows(rows: &[TowerRow]) -> (Vec<TowerRow>, usize) {
    let mut hidden_quiet_count = 0usize;
    let visible = rows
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
    (visible, hidden_quiet_count)
}

pub fn filter_tower_snapshot(base: &TowerSnapshot, filter: TowerFilter) -> TowerSnapshot {
    if filter == TowerFilter::Inbox {
        return TowerSnapshot {
            rows: Vec::new(),
            inbox_rows: base.inbox_rows.clone(),
            hidden_quiet_count: 0,
            ..base.clone()
        };
    }
    let inbox_rows = if filter.shows_inbox() {
        base.inbox_rows.clone()
    } else {
        Vec::new()
    };
    let (rows, hidden_quiet_count) = match filter {
        TowerFilter::All => (base.rows.clone(), 0),
        TowerFilter::Recent => filter_recent_rows(&base.rows),
        _ => (
            base.rows
                .iter()
                .filter(|r| filter.matches(r.phase_tone))
                .cloned()
                .collect(),
            0,
        ),
    };
    TowerSnapshot {
        rows,
        inbox_rows,
        hidden_quiet_count,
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
    let total = snapshot.visible_len();
    if total == 0 {
        state.selected_row = 0;
        state.selected_thread_id = None;
        state.selected_row_key = None;
        state.armed_protected_approval = None;
        return;
    }

    let matched_idx = state
        .selected_row_key
        .as_ref()
        .and_then(|key| snapshot.position_of_key(key))
        .or_else(|| {
            state
                .selected_thread_id
                .as_deref()
                .and_then(|tid| snapshot.position_of_key(&TowerRowKey::Thread(tid.to_string())))
        });
    let new_idx = matched_idx.unwrap_or_else(|| state.selected_row.min(total - 1));
    let Some(new_key) = snapshot.row_key_at(new_idx) else {
        return;
    };
    let changed = state.selected_row_key.as_ref() != Some(&new_key);

    state.selected_row = new_idx;
    state.selected_thread_id = match &new_key {
        TowerRowKey::Thread(tid) => Some(tid.clone()),
        TowerRowKey::Inbox(_) => None,
    };
    state.selected_row_key = Some(new_key);
    if changed {
        state.selected_at = Instant::now();
        state.armed_protected_approval = None;
    } else if let Some(ref armed) = state.armed_protected_approval {
        let still_matches = snapshot.thread_row_at(new_idx).is_some_and(|row| {
            row.pending_permission
                .as_ref()
                .is_some_and(|p| p.request_id == armed.request_id)
        });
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
    let total = snapshot.visible_len();
    if total == 0 {
        state.selected_row = 0;
        state.selected_thread_id = None;
        state.selected_row_key = None;
        state.armed_protected_approval = None;
        return;
    }
    let clamped = target_idx.min(total - 1);
    let Some(new_key) = snapshot.row_key_at(clamped) else {
        return;
    };
    let changed = state.selected_row_key.as_ref() != Some(&new_key);
    state.selected_row = clamped;
    state.selected_thread_id = match &new_key {
        TowerRowKey::Thread(tid) => Some(tid.clone()),
        TowerRowKey::Inbox(_) => None,
    };
    state.selected_row_key = Some(new_key);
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
    snapshot.thread_row_at(state.selected_row)
}

pub fn current_selected_inbox_row<'a>(
    state: &mut ControlTowerState,
    snapshot: &'a TowerSnapshot,
) -> Option<&'a TowerInboxRow> {
    sync_tower_selection(state, snapshot);
    snapshot.inbox_row_at(state.selected_row)
}

pub fn resolve_feature_inbox_jump_thread(
    row: &TowerInboxRow,
    thread_cwds: &HashMap<String, String>,
) -> Option<String> {
    if let Some(tid) = row
        .thread_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(tid.to_string());
    }
    let target_ws = row
        .workspace_root
        .as_deref()
        .map(|p| p.trim().trim_end_matches('/'))
        .filter(|s| !s.is_empty())?;
    let mut matches: Vec<&str> = thread_cwds
        .iter()
        .filter(|(_, cwd)| cwd.trim().trim_end_matches('/') == target_ws)
        .map(|(tid, _)| tid.as_str())
        .collect();
    matches.sort_unstable();
    matches.first().map(|tid| (*tid).to_string())
}

fn push_open_http_target_effects(raw: &str, effects: &mut Vec<HostEffect>) {
    match prepare_link_target(raw) {
        Ok(ValidatedLinkTarget::Url(url)) => {
            effects.push(HostEffect::QueueAction(AppAction::OpenLink { url }));
            effects.push(HostEffect::ShowNotice {
                kind: NoticeKind::Info,
                message: "Opening target link...".to_string(),
                detail: None,
            });
        }
        Ok(ValidatedLinkTarget::FilePath(_)) | Err(_) => {
            effects.push(HostEffect::ShowNotice {
                kind: NoticeKind::Warning,
                message: format!("Invalid target URL: {raw}"),
                detail: None,
            });
        }
    }
}

pub fn finalize_feature_open_inbox_target(
    snapshot: &TowerSnapshot,
    thread_cwds: &HashMap<String, String>,
    item_id: &str,
    effects: &mut Vec<HostEffect>,
) {
    let Some(row) = snapshot.inbox_rows.iter().find(|r| r.item_id == item_id) else {
        return;
    };
    let Some(raw) = row
        .target
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        effects.push(HostEffect::ShowNotice {
            kind: NoticeKind::Info,
            message: "Review item has no target URL or path".to_string(),
            detail: None,
        });
        return;
    };
    if is_http_or_https_url(raw) {
        push_open_http_target_effects(raw, effects);
        return;
    }
    let safe_target = sanitize_target_for_notice(raw);
    if let Some(tid) = resolve_feature_inbox_jump_thread(row, thread_cwds) {
        effects.push(HostEffect::SwitchThread(tid));
    }
    effects.push(HostEffect::ShowNotice {
        kind: NoticeKind::Info,
        message: format!("Local target: {safe_target}"),
        detail: None,
    });
}

pub fn remove_inbox_row_from_snapshot(snapshot: &mut TowerSnapshot, item_id: &str) {
    let before = snapshot.inbox_rows.len();
    snapshot.inbox_rows.retain(|r| r.item_id != item_id);
    if snapshot.inbox_rows.len() < before {
        snapshot.inbox_count = snapshot.inbox_count.saturating_sub(1);
    }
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
