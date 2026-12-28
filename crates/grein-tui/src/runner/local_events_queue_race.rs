use crate::app::render_cache::StatusNoticeKind;
use crate::app::{App, AppAction};
use crate::engine_port::ProviderQuotaSnapshot;

use super::dispatch::RunnerLocalEvent;
use super::dispatch_loop::RunnerDispatchState;
use super::local_events::prune_queue_id_mapping;

pub(super) fn process_queue_or_race_local_event(
    app: &mut App,
    event: RunnerLocalEvent,
    dispatch_state: &mut RunnerDispatchState,
) {
    match event {
        RunnerLocalEvent::PromptEnqueued {
            thread_id,
            local_id,
            result,
        } => {
            if let Some(lid) = local_id {
                let deferred_thread = dispatch_state.deferred_pops.remove(&lid);
                super::dispatch_loop::handle_deferred_edit_on_enqueued(
                    app,
                    dispatch_state,
                    &lid,
                    &thread_id,
                    &result,
                    deferred_thread.is_some(),
                );
                dispatch_state.claimed_local_queue_ids.remove(&lid);
                dispatch_state.in_flight_pop_queue_ids.remove(&lid);
                if result.started && deferred_thread.is_some() {
                    app.set_persistent_notice("Queued prompt had already started");
                }
                if !result.queue_id.is_empty() && !result.started {
                    dispatch_state
                        .local_to_server_queue_ids
                        .insert(lid.clone(), (thread_id.clone(), result.queue_id.clone()));
                    if let Some(pop_tid) = deferred_thread {
                        app.pending_actions.push_back(AppAction::PopQueuedPrompt {
                            thread_id: pop_tid,
                            queue_id: result.queue_id.clone(),
                        });
                    }
                }
                if !result.started && result.queue_id.is_empty() {
                    let cleared_same_edit = app
                        .composer
                        .editing_queued
                        .as_ref()
                        .is_some_and(|e| e.thread_id == thread_id && e.queue_id == lid);
                    if cleared_same_edit {
                        app.composer.editing_queued = None;
                        app.restore_stashed_thread_draft(&thread_id);
                    }
                }
                let mut remove_key = false;
                if let Some(items) = app.thread_store.thread_queued_turns.get_mut(&thread_id) {
                    if result.started
                        || result.queue_id.is_empty()
                        || (result.queue_id != lid
                            && items.iter().any(|i| i.queue_id == result.queue_id))
                    {
                        items.retain(|i| i.queue_id != lid);
                    } else if let Some(existing) = items.iter_mut().find(|i| i.queue_id == lid) {
                        existing.queue_id = result.queue_id;
                    }
                    remove_key = items.is_empty();
                }
                if remove_key {
                    app.thread_store.thread_queued_turns.remove(&thread_id);
                }
            }
        }
        RunnerLocalEvent::PromptEnqueueFailed {
            thread_id,
            local_id,
            err,
        } => {
            super::dispatch_loop::handle_prompt_enqueue_failed(
                app,
                dispatch_state,
                thread_id,
                local_id,
                err,
            );
        }
        RunnerLocalEvent::QueuedPromptPopped { thread_id, removed } => {
            prune_queue_id_mapping(dispatch_state, &thread_id, &removed.queue_id);
            app.composer
                .pending_edit_originals
                .remove(&(thread_id.clone(), removed.queue_id.clone()));
            let cleared_same_edit = app
                .composer
                .editing_queued
                .as_ref()
                .is_some_and(|e| e.thread_id == thread_id && e.queue_id == removed.queue_id);
            if cleared_same_edit {
                app.composer.editing_queued = None;
                app.restore_stashed_thread_draft(&thread_id);
            }
            let mut remove_key = false;
            if let Some(items) = app.thread_store.thread_queued_turns.get_mut(&thread_id) {
                items.retain(|i| i.queue_id != removed.queue_id);
                remove_key = items.is_empty();
            }
            if remove_key {
                app.thread_store.thread_queued_turns.remove(&thread_id);
            }
            let apply_to_composer = thread_id == app.thread_store.active_thread_id
                && app.composer.editing_queued.is_none();
            if apply_to_composer {
                let already_in_buffer = cleared_same_edit
                    && !removed.content.is_empty()
                    && (app.composer.input_buffer == removed.content
                        || app
                            .composer
                            .input_buffer
                            .ends_with(&format!("\n\n{}", removed.content)));
                let had_draft = !app.composer.input_buffer.is_empty()
                    || !app.composer.pending_attachments.is_empty();
                if already_in_buffer {
                    app.composer.pending_attachments.extend(removed.attachments);
                } else if had_draft {
                    let combined = match (
                        removed.content.is_empty(),
                        app.composer.input_buffer.is_empty(),
                    ) {
                        (true, _) => app.composer.input_buffer.clone(),
                        (false, true) => removed.content,
                        (false, false) => {
                            format!("{}\n\n{}", removed.content, app.composer.input_buffer)
                        }
                    };
                    app.composer.input_buffer = combined;
                    app.composer.pending_attachments.extend(removed.attachments);
                    app.set_persistent_notice("Combined recalled prompt with current draft");
                } else {
                    app.composer.input_buffer = removed.content;
                    app.composer.pending_attachments = removed.attachments;
                    app.interaction.status_notice = None;
                }
                app.composer.cursor_position = app.composer.input_buffer.len();
                app.composer.composer_history.reset_navigation();
                app.composer.composer_desired_col = None;
                app.composer.composer_completion_dismissed = false;
                app.composer.slash_popup_dismissed = false;
                app.composer.slash_popup_idx = 0;
                app.worktree_panel.worktree_autocomplete_open = false;
                app.worktree_panel.worktree_autocomplete_idx = 0;
                app.sync_worktree_autocomplete(true);
                app.sync_composer_completion();
                if !app.active_is_terminal() && !app.active_is_group() {
                    app.set_focus(crate::app::FocusedPane::Composer);
                }
            } else if app
                .thread_store
                .thread_drafts
                .get(&thread_id)
                .is_some_and(|d| !d.is_empty())
                || app
                    .thread_store
                    .thread_pending_attachments
                    .get(&thread_id)
                    .is_some_and(|a| !a.is_empty())
            {
                let existing = app
                    .thread_store
                    .thread_drafts
                    .get(&thread_id)
                    .cloned()
                    .unwrap_or_default();
                let combined = match (removed.content.is_empty(), existing.is_empty()) {
                    (true, _) => existing,
                    (false, true) => removed.content,
                    (false, false) => format!("{}\n\n{}", removed.content, existing),
                };
                app.thread_store
                    .thread_drafts
                    .insert(thread_id.clone(), combined);
                if !removed.attachments.is_empty() {
                    app.thread_store
                        .thread_pending_attachments
                        .entry(thread_id)
                        .or_default()
                        .extend(removed.attachments);
                }
                app.set_persistent_notice("Combined recalled prompt with current draft");
            } else {
                app.thread_store
                    .thread_drafts
                    .insert(thread_id.clone(), removed.content);
                if removed.attachments.is_empty() {
                    app.thread_store
                        .thread_pending_attachments
                        .remove(&thread_id);
                } else {
                    app.thread_store
                        .thread_pending_attachments
                        .insert(thread_id, removed.attachments);
                }
            }
        }
        RunnerLocalEvent::QueuedPromptPopFailed {
            thread_id,
            queue_id,
            err,
        } => {
            super::dispatch_loop::handle_queued_prompt_pop_failed(
                app,
                dispatch_state,
                thread_id,
                queue_id,
                err,
            );
        }
        RunnerLocalEvent::QueuedPromptEditSucceeded {
            thread_id,
            queue_id,
        } => {
            super::dispatch_loop::handle_queued_prompt_edit_succeeded(app, thread_id, queue_id);
        }
        RunnerLocalEvent::QueuedPromptEditFailed {
            thread_id,
            queue_id,
            prompt,
            err,
        } => {
            super::dispatch_loop::handle_queued_prompt_edit_failed(
                app, thread_id, queue_id, prompt, err,
            );
        }
        RunnerLocalEvent::RacesListed(races) => {
            app.apply_races_listed(races);
        }
        RunnerLocalEvent::RaceStarted(race) => {
            let race_id = race.id;
            app.upsert_race_snapshot(*race);
            if app
                .interaction
                .stage_views
                .is_enabled(crate::stage_views::StageViewId::RaceScorecard)
            {
                app.open_race_scorecard(Some(race_id));
            }
            app.set_positive_toast("Started fork-and-race");
        }
        RunnerLocalEvent::RaceUpdated(race) => {
            app.upsert_race_snapshot(*race);
            if app.interaction.status_notice.as_deref() == Some("Checking apply preflight...") {
                app.clear_status_notice();
            }
        }
        RunnerLocalEvent::RaceResolved(result) => {
            let summary = result.summary.clone();
            let conflicts = result.conflicting_files.len();
            app.upsert_race_snapshot(result.race);
            if conflicts > 0 {
                app.set_typed_notice(
                    StatusNoticeKind::Warning,
                    format!("{summary} ({conflicts} file(s) with conflicts)"),
                    None,
                );
            } else {
                app.set_positive_toast(summary);
            }
        }
        _ => {
            debug_assert!(
                false,
                "unexpected local event variant routed to queue/race handler"
            );
        }
    }
}

pub(super) fn apply_provider_quota_loaded(
    app: &mut App,
    thread_id: Option<String>,
    snapshot: Option<ProviderQuotaSnapshot>,
    error: Option<String>,
) {
    let target_id = match thread_id.filter(|s| !s.is_empty()) {
        Some(tid) => {
            if !app.thread_store.threads.iter().any(|t| t.id == tid) {
                return;
            }
            tid
        }
        None => app.thread_store.active_thread_id.clone(),
    };

    if let Some((status, note)) = snapshot
        .filter(|s| !s.groups.is_empty())
        .and_then(|snap| super::quota_format::format_provider_quota_summary(&snap))
    {
        app.set_typed_notice(StatusNoticeKind::Info, status, None);
        if !target_id.is_empty() {
            app.append_local_join_note(&target_id, note);
        }
    } else if let Some(err) = error.filter(|s| !s.trim().is_empty()) {
        let msg = format!("Quota unavailable: {err}");
        app.set_typed_notice(StatusNoticeKind::Warning, msg.clone(), None);
        if !target_id.is_empty() {
            app.append_local_join_note(&target_id, msg);
        }
    }
}
