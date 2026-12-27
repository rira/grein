use std::collections::HashSet;
use std::time::{Duration, Instant};

use crate::app::render_cache::StatusNoticeKind;
use crate::app::{App, AppAction};
use crate::engine_port::{HydratedSession, ThreadMeta};

use super::dispatch_loop::RunnerDispatchState;
use super::reconnect;

pub(super) const MAX_HYDRATION_RETRIES: u8 = 5;
const HYDRATION_BACKOFF_MS: [u64; MAX_HYDRATION_RETRIES as usize] =
    [500, 1_000, 2_000, 4_000, 8_000];

pub(super) fn apply_thread_cwd_changed(app: &mut App, thread_id: String, resolved: String) {
    if let Some(meta) = app.thread_store.thread_meta.get_mut(&thread_id) {
        meta.cwd = Some(resolved.clone());
    }
    if thread_id == app.thread_store.active_thread_id {
        if app.composer.last_autocomplete_cwd.as_deref() != Some(resolved.as_str()) {
            app.composer.autocomplete_workspace_files.clear();
            app.composer.composer_completion = None;
            app.composer.last_autocomplete_cwd = Some(resolved.clone());
        }
        app.queue_autocomplete_context_fetch(Some(resolved));
    }
}

pub(super) fn handle_hydration_failed(
    app: &mut App,
    dispatch_state: &mut RunnerDispatchState,
    err: String,
) {
    let attempts = dispatch_state.hydration_retry_attempts.saturating_add(1);
    dispatch_state.hydration_in_flight = false;
    if attempts <= MAX_HYDRATION_RETRIES {
        let delay_ms = HYDRATION_BACKOFF_MS
            .get(usize::from(attempts - 1))
            .copied()
            .unwrap_or(8_000);
        dispatch_state.hydration_retry_attempts = attempts;
        dispatch_state.hydration_retry_at = Some(Instant::now() + Duration::from_millis(delay_ms));
        app.set_typed_notice(
            StatusNoticeKind::Warning,
            format!("Reconnect hydration failed ({err}) — retrying ({attempts}/{MAX_HYDRATION_RETRIES})"),
            None,
        );
    } else {
        dispatch_state.hydration_retry_attempts = 0;
        dispatch_state.hydration_retry_at = None;
        app.set_typed_notice(
            StatusNoticeKind::Error,
            format!("Reconnect hydration failed after {MAX_HYDRATION_RETRIES} retries: {err}"),
            None,
        );
    }
}

pub(super) fn maybe_retry_hydration(
    app: &mut App,
    dispatch_state: &mut RunnerDispatchState,
    now: Instant,
) -> bool {
    if dispatch_state.hydration_in_flight {
        return false;
    }
    let Some(retry_at) = dispatch_state.hydration_retry_at else {
        return false;
    };
    if now < retry_at {
        return false;
    }
    dispatch_state.hydration_retry_at = None;
    dispatch_state.hydration_in_flight = true;
    if !app
        .pending_actions
        .iter()
        .any(|a| matches!(a, AppAction::HydrateSession))
    {
        app.pending_actions.push_back(AppAction::HydrateSession);
    }
    true
}

pub(super) fn handle_session_hydrated(
    app: &mut App,
    dispatch_state: &mut RunnerDispatchState,
    session: &HydratedSession,
    meta: Vec<ThreadMeta>,
) {
    dispatch_state.hydration_in_flight = false;
    dispatch_state.hydration_retry_attempts = 0;
    dispatch_state.hydration_retry_at = None;
    dispatch_state.requested_agent_options.clear();
    dispatch_state.agent_options_retries.clear();
    dispatch_state.pending_local_user_turns.clear();
    dispatch_state.local_to_server_queue_ids.clear();
    dispatch_state.claimed_local_queue_ids.clear();
    dispatch_state.deferred_pops.clear();
    dispatch_state.deferred_edits.clear();
    dispatch_state.in_flight_pop_queue_ids.clear();
    let completed = std::mem::take(&mut dispatch_state.terminal_since_hydration);
    reconnect::apply_reconnected_session(app, session, meta);
    restore_terminal_after_stale_hydration(app, session, &completed);
}

pub(super) fn restore_terminal_after_stale_hydration(
    app: &mut App,
    session: &HydratedSession,
    completed_during_hydrate: &HashSet<String>,
) {
    for tid in completed_during_hydrate {
        let hydrated_active = session
            .threads
            .iter()
            .find(|t| t.id == *tid)
            .is_some_and(super::engine_events::hydration_thread_is_active);
        if hydrated_active {
            app.thread_store
                .thread_statuses
                .insert(tid.clone(), "idle".to_string());
            app.thread_store.streaming_assistant_threads.remove(tid);
            app.thread_store.thread_active_tool.remove(tid);
            app.thread_store.thread_active_tools.remove(tid);
            app.thread_store.thread_turn_started_ms.remove(tid);
            app.thread_store.thread_last_acp_activity_ms.remove(tid);
            app.thread_store.thread_thoughts.remove(tid);
            app.clear_stale_cancelling_for_status(tid, "idle");
            if let Some(blocks) = app.thread_store.thread_blocks.get_mut(tid) {
                blocks.clear_active_user_turns();
            }
        }
    }
}
