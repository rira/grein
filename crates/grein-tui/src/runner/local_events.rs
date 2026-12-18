use tokio::sync::mpsc;

use crate::app::render_cache::StatusNoticeKind;
use crate::app::{find_config_option, match_config_choice, App, AppAction, UnreadBadge};
use crate::engine_port::{ProviderQuotaSnapshot, ThreadMeta, TuiEngineEvent};

use super::dispatch_loop::{cache_snapshot_options, handle_streamed_engine_event, RunnerDispatchState};
use super::dispatch::RunnerLocalEvent;
use super::engine_events::{apply_engine_event, apply_resumed_thread, apply_user_turn_started};
use super::reconnect;
use super::transcript_sync::{
    ensure_paragraph_break, format_user_display_prompt, sync_thread_blocks_md,
    with_thread_transcript_mut,
};
use super::tree_order::rebuild_tree_nodes as rebuild_nodes;

fn take_matching_pending_local_turn(
    state: &mut RunnerDispatchState,
    thread_id: &str,
    queue_id: Option<&str>,
    raw_prompt: &str,
    attachment_count: usize,
) -> bool {
    let Some(entries) = state.pending_local_user_turns.get_mut(thread_id) else {
        return false;
    };
    let idx = entries.iter().position(|entry| {
        if let Some(qid) = queue_id {
            if entry.queue_id.as_deref() == Some(qid) {
                return true;
            }
        }
        entry.queue_id.is_none()
            && entry.attachment_count == attachment_count
            && entry.raw_prompt.trim() == raw_prompt.trim()
    });
    if let Some(pos) = idx {
        entries.remove(pos);
        if entries.is_empty() {
            state.pending_local_user_turns.remove(thread_id);
        }
        true
    } else {
        false
    }
}

pub(super) fn process_streamed_engine_event(
    app: &mut App,
    event: TuiEngineEvent,
    dispatch_state: &mut RunnerDispatchState,
) {
    match &event {
        TuiEngineEvent::ThreadDeleted { thread_id, .. } => {
            dispatch_state.requested_agent_options.remove(thread_id);
            dispatch_state.pending_local_user_turns.remove(thread_id);
        }
        TuiEngineEvent::TurnCompleted { thread_id, .. }
        | TuiEngineEvent::ThreadError { thread_id, .. } => {
            if let Some(entries) = dispatch_state.pending_local_user_turns.get_mut(thread_id) {
                entries.retain(|e| e.queue_id.is_some());
                if entries.is_empty() {
                    dispatch_state.pending_local_user_turns.remove(thread_id);
                }
            }
        }
        _ => {}
    }
    if let TuiEngineEvent::UserTurnStarted {
        thread_id,
        queue_id,
        user_node_id,
        content,
        attachment_count,
    } = event
    {
        let matched = take_matching_pending_local_turn(
            dispatch_state,
            &thread_id,
            queue_id.as_deref(),
            &content,
            attachment_count,
        );
        apply_user_turn_started(
            app,
            thread_id,
            queue_id,
            user_node_id,
            content,
            attachment_count,
            matched,
        );
        return;
    }
    handle_streamed_engine_event(
        app,
        event,
        &mut dispatch_state.pending_local_merges,
        &mut dispatch_state.fallback_applied_merges,
    );
}

pub(super) fn apply_runner_error(app: &mut App, thread_id_opt: Option<String>, message: String) {
    let target_thread = thread_id_opt.unwrap_or_else(|| app.thread_store.active_thread_id.clone());
    app.thread_store.streaming_assistant_threads.remove(&target_thread);
    app.thread_store.thread_thoughts.remove(&target_thread);
    app.thread_store.thread_active_tool.remove(&target_thread);
    app.thread_store.thread_active_tools.remove(&target_thread);
    app.thread_store.thread_turn_started_ms.remove(&target_thread);
    app.thread_store.thread_statuses
        .insert(target_thread.clone(), "error".to_string());
    app.dopamine.turn_metrics.clear_thread(&target_thread);
    if target_thread != app.thread_store.active_thread_id {
        app.mark_unread_badge(&target_thread, UnreadBadge::Attention);
    }
    app.set_persistent_notice(format!("Error: {message}"));
    with_thread_transcript_mut(app, &target_thread, |buf| {
        ensure_paragraph_break(buf);
        buf.push_str(&format!("Error: {message}\n\n"));
    });
    app.thread_store.thread_blocks
        .entry(target_thread.clone())
        .or_default()
        .push_error(message);
    sync_thread_blocks_md(app, &target_thread);
    if target_thread == app.thread_store.active_thread_id {
        app.sync_anchors();
    }
}

pub(super) fn process_runner_local_event(
    app: &mut App,
    local_event: RunnerLocalEvent,
    engine_events: &mut mpsc::UnboundedReceiver<TuiEngineEvent>,
    dispatch_state: &mut RunnerDispatchState,
) {
    match local_event {
        RunnerLocalEvent::Engine(event) => apply_engine_event(app, event),
        RunnerLocalEvent::OptimisticThreadMeta(meta) => {
            if let Some(existing) = app.thread_store.thread_meta.get_mut(&meta.thread_id) {
                let mut changed = false;
                if existing.kind == grein_core::ThreadKind::Agent
                    && meta.kind != grein_core::ThreadKind::Agent
                {
                    existing.kind = meta.kind;
                    changed = true;
                }
                if existing.parent_thread_id.is_none() && meta.parent_thread_id.is_some() {
                    existing.parent_thread_id = meta.parent_thread_id;
                    changed = true;
                }
                if existing.cwd.is_none() && meta.cwd.is_some() {
                    existing.cwd = meta.cwd;
                    changed = true;
                }
                if existing.workspace_root.is_none() && meta.workspace_root.is_some() {
                    existing.workspace_root = meta.workspace_root;
                    changed = true;
                }
                if existing.agent_provider.is_none() && meta.agent_provider.is_some() {
                    existing.agent_provider = meta.agent_provider;
                    changed = true;
                }
                if existing.profile_id.is_none() && meta.profile_id.is_some() {
                    existing.profile_id = meta.profile_id;
                    changed = true;
                }
                if changed {
                    let active = app.thread_store.active_thread_id.clone();
                    app.unfold_ancestors_for(&active);
                    rebuild_nodes(app);
                    app.sync_focus_for_active_thread();
                    app.maybe_request_pty_snapshot(&active);
                    let prev_cwd = app.composer.last_autocomplete_cwd.clone();
                    app.refresh_autocomplete_context_for_active(prev_cwd);
                }
            } else {
                app.thread_store.thread_meta.insert(meta.thread_id.clone(), meta);
                let active = app.thread_store.active_thread_id.clone();
                app.unfold_ancestors_for(&active);
                rebuild_nodes(app);
                app.sync_focus_for_active_thread();
                app.maybe_request_pty_snapshot(&active);
                let prev_cwd = app.composer.last_autocomplete_cwd.clone();
                app.refresh_autocomplete_context_for_active(prev_cwd);
            }
        }
        RunnerLocalEvent::StatusNotice(notice) => {
            if notice.starts_with("Copied ") {
                app.set_positive_toast(notice);
            } else {
                app.set_persistent_notice(notice);
            }
        }
        RunnerLocalEvent::AgentProvidersListed(providers) => {
            app.set_agent_providers(providers);
        }
        RunnerLocalEvent::ProfilesListed(profiles) => {
            app.set_profiles(profiles);
        }
        RunnerLocalEvent::ProviderSwitched { thread_id, provider } => {
            let label = app
                .ui_prefs.agent_providers
                .iter()
                .find(|p| p.id.eq_ignore_ascii_case(&provider))
                .map(|p| p.display_name.clone())
                .unwrap_or_else(|| provider.clone());
            app.thread_store.thread_meta
                .entry(thread_id.clone())
                .and_modify(|m| m.agent_provider = Some(provider.clone()))
                .or_insert_with(|| ThreadMeta {
                    thread_id: thread_id.clone(),
                    agent_provider: Some(provider),
                    ..ThreadMeta::default()
                });
            app.clear_thread_subagents_state(&thread_id);
            app.thread_store.thread_commands.remove(&thread_id);
            dispatch_state.requested_agent_options.remove(&thread_id);
            dispatch_state.agent_options_retries.remove(&thread_id);
            if thread_id == app.thread_store.active_thread_id {
                app.sync_composer_completion();
            }
            rebuild_nodes(app);
            app.set_positive_toast(format!("Switched agent to {label}"));
        }
        RunnerLocalEvent::PtySnapshotLoaded { thread_id, snapshot } => {
            apply_engine_event(
                app,
                TuiEngineEvent::PtyScreenUpdated { thread_id, snapshot },
            );
        }
        RunnerLocalEvent::WorktreeReady { thread_id, path } => {
            if let Some(meta) = app.thread_store.thread_meta.get_mut(&thread_id) {
                meta.cwd = Some(path.clone());
            }
            app.set_positive_toast(format!("Worktree ready: {path}"));
            if thread_id == app.thread_store.active_thread_id {
                if app.composer.last_autocomplete_cwd.as_deref() != Some(path.as_str()) {
                    app.composer.autocomplete_workspace_files.clear();
                    app.composer.composer_completion = None;
                    app.composer.last_autocomplete_cwd = Some(path.clone());
                }
                app.queue_autocomplete_context_fetch(Some(path));
            }
        }
        RunnerLocalEvent::WorktreesListed(entries) => {
            app.worktree_panel.worktree_list_in_flight = false;
            app.worktree_panel.worktrees = entries;
            app.clamp_worktree_selection();
            app.sync_worktree_autocomplete(false);
            app.maybe_fetch_selected_worktree_diff(false);
            if app.interaction.status_notice.as_deref() == Some("Refreshing worktrees...") {
                app.clear_status_notice();
            }
        }
        RunnerLocalEvent::WorktreesListFailed(err) => {
            app.worktree_panel.worktree_list_in_flight = false;
            app.set_persistent_notice(format!("List worktrees failed: {err}"));
        }
        RunnerLocalEvent::WorktreeSwitched { thread_id, path } => {
            if let Some(meta) = app.thread_store.thread_meta.get_mut(&thread_id) {
                meta.cwd = Some(path.clone());
            }
            if thread_id == app.thread_store.active_thread_id {
                if app.composer.last_autocomplete_cwd.as_deref() != Some(path.as_str()) {
                    app.composer.autocomplete_workspace_files.clear();
                    app.composer.composer_completion = None;
                    app.composer.last_autocomplete_cwd = Some(path.clone());
                }
                app.queue_autocomplete_context_fetch(Some(path.clone()));
            }
            app.set_positive_toast(format!("Switched worktree: {path}"));
        }
        RunnerLocalEvent::WorktreeRemoved { path } => {
            app.worktree_panel.worktrees.retain(|w| w.path != path);
            app.clamp_worktree_selection();
            if app.worktree_panel.worktree_diff_path.as_deref() == Some(path.as_str()) {
                app.worktree_panel.worktree_diff_path = None;
                app.worktree_panel.worktree_diff_preview.clear();
                app.worktree_panel.worktree_diff_scroll = 0;
                app.worktree_panel.worktree_diff_max_scroll = 0;
            }
            app.maybe_fetch_selected_worktree_diff(false);
            app.set_positive_toast(format!("Deleted worktree: {path}"));
        }
        RunnerLocalEvent::WorktreeDiffLoaded { path, diff } => {
            if app.worktree_panel.worktree_diff_in_flight.as_deref() == Some(path.as_str()) {
                app.worktree_panel.worktree_diff_in_flight = None;
            }
            if app.worktree_panel.worktree_diff_path.as_deref() == Some(path.as_str()) {
                app.worktree_panel.worktree_diff_preview = diff;
                app.worktree_panel.worktree_diff_scroll = 0;
                app.worktree_panel.worktree_diff_max_scroll = 0;
            }
        }
        RunnerLocalEvent::WorktreeDiffFailed { path, err } => {
            if app.worktree_panel.worktree_diff_in_flight.as_deref() == Some(path.as_str()) {
                app.worktree_panel.worktree_diff_in_flight = None;
            }
            if app.worktree_panel.worktree_diff_path.as_deref() == Some(path.as_str()) {
                app.worktree_panel.worktree_diff_preview = format!("Diff unavailable: {err}");
            }
        }
        RunnerLocalEvent::WorktreesPruned(summary) => {
            let msg = if summary.trim().is_empty() {
                "Pruned stale worktrees".to_string()
            } else {
                summary
            };
            app.set_positive_toast(msg);
        }
        RunnerLocalEvent::AutocompleteContextLoaded {
            cwd,
            generation,
            prompts,
            files,
        } => {
            reconnect::apply_autocomplete_context_loaded(app, cwd, generation, prompts, files);
        }
        RunnerLocalEvent::SessionHydrated { session, meta } => {
            dispatch_state.requested_agent_options.clear();
            dispatch_state.agent_options_retries.clear();
            reconnect::apply_reconnected_session(app, &session, meta);
        }
        RunnerLocalEvent::ClipboardPasted {
            token,
            target,
            prefer_image,
            primary,
            image,
            text,
            err,
        } => {
            if dispatch_state
                .paste_deadline
                .is_some_and(|(active_token, _)| active_token == token)
            {
                dispatch_state.paste_deadline = None;
            }
            if let Some(target) = target {
                app.apply_clipboard_pasted_for_target(
                    &target,
                    prefer_image,
                    primary,
                    image,
                    text,
                    err,
                );
            } else {
                app.apply_clipboard_pasted(prefer_image, primary, image, text, err);
            }
        }
        RunnerLocalEvent::OpenConfigPicker {
            snapshot,
            config_id,
        } => {
            cache_snapshot_options(app, &snapshot);
            app.open_config_picker_from_options(&snapshot.thread_id, &config_id);
        }
        RunnerLocalEvent::ResolveConfigQuery {
            snapshot,
            config_id,
            query,
            set_default,
        } => {
            cache_snapshot_options(app, &snapshot);
            let tid = snapshot.thread_id.clone();
            if let Some(opt) = app
                .thread_store.thread_config_options
                .get(&tid)
                .and_then(|opts| find_config_option(opts, &config_id))
                .cloned()
            {
                if opt.options.is_empty() {
                    app.pending_actions.push_back(AppAction::SetAgentConfig {
                        thread_id: tid,
                        config_id: opt.id,
                        value: query,
                        set_default,
                    });
                } else if let Some(choice) = match_config_choice(&opt.options, &query) {
                    app.pending_actions.push_back(AppAction::SetAgentConfig {
                        thread_id: tid,
                        config_id: opt.id,
                        value: choice.value.clone(),
                        set_default,
                    });
                } else {
                    app.set_persistent_notice(format!("No {} option matching '{query}'", opt.name));
                }
            } else {
                app.set_persistent_notice(format!("Option '{config_id}' not exposed by agent"));
            }
        }
        RunnerLocalEvent::ConfigApplied {
            snapshot,
            config_id,
            value,
            set_default,
        } => {
            cache_snapshot_options(app, &snapshot);
            let tid = if snapshot.thread_id.is_empty() {
                app.thread_store.active_thread_id.clone()
            } else {
                snapshot.thread_id
            };
            if snapshot.config_options.is_empty() {
                if let Some(opts) = app.thread_store.thread_config_options.get_mut(&tid) {
                    if let Some(opt) = opts.iter_mut().find(|o| o.id == config_id) {
                        opt.current_value = value.clone();
                    }
                    let cloned = opts.clone();
                    app.sync_agent_meta_from_config_options(&tid, &cloned);
                }
            }
            let scope = if set_default { "default" } else { "branch" };
            app.set_positive_toast(format!("Set {config_id} = {value} ({scope})"));
        }
        RunnerLocalEvent::CommandsFetched { snapshot } => {
            dispatch_state.agent_options_retries.remove(&snapshot.thread_id);
            cache_snapshot_options(app, &snapshot);
            let tid = snapshot.thread_id.clone();
            app.record_agent_commands_note(&tid, &snapshot.available_commands);
        }
        RunnerLocalEvent::AgentOptionsHydrated { snapshot } => {
            dispatch_state.agent_options_retries.remove(&snapshot.thread_id);
            cache_snapshot_options(app, &snapshot);
        }
        RunnerLocalEvent::AgentOptionsFetchFailed { thread_id } => {
            dispatch_state.requested_agent_options.remove(&thread_id);
            const BACKOFF_MS: [u64; 3] = [100, 1_000, 4_000];
            let prev_attempts = dispatch_state
                .agent_options_retries
                .get(&thread_id)
                .map_or(0, |(n, _)| *n);
            let attempts = prev_attempts.saturating_add(1);
            let delay_ms = BACKOFF_MS
                .get(usize::from(prev_attempts))
                .copied()
                .unwrap_or(4_000);
            let delay = std::time::Duration::from_millis(delay_ms);
            dispatch_state
                .agent_options_retries
                .insert(thread_id, (attempts, std::time::Instant::now() + delay));
        }
        RunnerLocalEvent::AgentSessionsListed { thread_id, result } => {
            app.apply_agent_sessions_listed(&thread_id, result);
        }
        RunnerLocalEvent::AgentSessionsListFailed { thread_id, err } => {
            app.apply_agent_sessions_list_failed(&thread_id, err);
        }
        RunnerLocalEvent::AgentSessionResumed { thread, cwd } => {
            apply_resumed_thread(app, thread, cwd);
        }
        RunnerLocalEvent::MergeFallback {
            thread_id,
            target_thread_id,
            summary,
        } => {
            while let Ok(ev) = engine_events.try_recv() {
                process_streamed_engine_event(app, ev, dispatch_state);
            }
            if let Some(cnt) = dispatch_state.pending_local_merges.get_mut(&thread_id) {
                if *cnt > 0 {
                    *cnt -= 1;
                    *dispatch_state
                        .fallback_applied_merges
                        .entry(thread_id.clone())
                        .or_insert(0) += 1;
                    apply_engine_event(
                        app,
                        TuiEngineEvent::ThreadMerged {
                            thread_id,
                            target_thread_id,
                            summary: summary.unwrap_or_default(),
                            source_title: None,
                            git_branch: None,
                            diff_stats: None,
                        },
                    );
                }
            }
        }
        RunnerLocalEvent::MergeAborted(thread_id) => {
            if let Some(cnt) = dispatch_state.pending_local_merges.get_mut(&thread_id) {
                if *cnt > 0 {
                    *cnt -= 1;
                }
            }
        }
        RunnerLocalEvent::ProviderQuotaLoaded {
            thread_id,
            snapshot,
            error,
        } => {
            apply_provider_quota_loaded(app, thread_id, snapshot, error);
        }
        RunnerLocalEvent::SubagentsListed { subagents } => {
            app.apply_subagents_listed(subagents);
        }
        RunnerLocalEvent::SubagentTranscriptLoaded {
            thread_id,
            subagent_id,
            snapshot,
        } => {
            app.apply_subagent_transcript_loaded(&thread_id, &subagent_id, snapshot);
        }
        RunnerLocalEvent::TurnEnqueueConfirmed {
            thread_id,
            raw_prompt,
            attachment_count,
            result,
        } => {
            if result.started {
                if !result.queue_id.is_empty() {
                    if let Some(entries) = dispatch_state.pending_local_user_turns.get_mut(&thread_id) {
                        if let Some(entry) = entries.iter_mut().find(|e| {
                            e.queue_id.is_none()
                                && e.attachment_count == attachment_count
                                && e.raw_prompt.trim() == raw_prompt.trim()
                        }) {
                            entry.queue_id = Some(result.queue_id);
                        }
                    }
                }
            } else {
                let _ = take_matching_pending_local_turn(
                    dispatch_state,
                    &thread_id,
                    None,
                    &raw_prompt,
                    attachment_count,
                );
                let display = format_user_display_prompt(&raw_prompt, attachment_count);
                if let Some(blocks) = app.thread_store.thread_blocks.get_mut(&thread_id) {
                    blocks.remove_unconfirmed_local_user_turn(&raw_prompt, &display);
                }
            }
        }
        RunnerLocalEvent::TurnDispatchFailed {
            thread_id,
            raw_prompt,
            attachment_count,
            err,
        } => {
            let _ = take_matching_pending_local_turn(
                dispatch_state,
                &thread_id,
                None,
                &raw_prompt,
                attachment_count,
            );
            apply_runner_error(app, Some(thread_id), err);
        }
        RunnerLocalEvent::PromptEnqueued {
            thread_id,
            local_id,
            result,
        } => {
            if let Some(lid) = local_id {
                if !result.queue_id.is_empty() {
                    dispatch_state
                        .local_to_server_queue_ids
                        .insert(lid.clone(), result.queue_id.clone());
                }
                let mut remove_key = false;
                if let Some(items) = app.thread_store.thread_queued_turns.get_mut(&thread_id) {
                    if result.started {
                        items.retain(|i| i.queue_id != lid);
                    } else if !result.queue_id.is_empty()
                        && !items.iter().any(|i| i.queue_id == result.queue_id)
                    {
                        if let Some(existing) = items.iter_mut().find(|i| i.queue_id == lid) {
                            existing.queue_id = result.queue_id;
                        }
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
            if let Some(lid) = local_id {
                let mut remove_key = false;
                if let Some(items) = app.thread_store.thread_queued_turns.get_mut(&thread_id) {
                    items.retain(|i| i.queue_id != lid);
                    remove_key = items.is_empty();
                }
                if remove_key {
                    app.thread_store.thread_queued_turns.remove(&thread_id);
                }
            }
            apply_runner_error(app, Some(thread_id), err);
        }
        RunnerLocalEvent::QueuedPromptPopped { thread_id, removed } => {
            let mut remove_key = false;
            if let Some(items) = app.thread_store.thread_queued_turns.get_mut(&thread_id) {
                items.retain(|i| i.queue_id != removed.queue_id);
                remove_key = items.is_empty();
            }
            if remove_key {
                app.thread_store.thread_queued_turns.remove(&thread_id);
            }
            if thread_id == app.thread_store.active_thread_id {
                app.composer.input_buffer = removed.content;
                app.composer.cursor_position = app.composer.input_buffer.len();
                app.composer.pending_attachments = removed.attachments;
                app.composer.composer_history.reset_navigation();
                app.composer.composer_desired_col = None;
                app.composer.composer_completion_dismissed = false;
                app.composer.slash_popup_dismissed = false;
                app.composer.slash_popup_idx = 0;
                app.worktree_panel.worktree_autocomplete_open = false;
                app.worktree_panel.worktree_autocomplete_idx = 0;
                app.interaction.status_notice = None;
                app.sync_worktree_autocomplete(true);
                app.sync_composer_completion();
                if !app.active_is_terminal() && !app.active_is_group() {
                    app.set_focus(crate::app::FocusedPane::Composer);
                }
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
    }
}

fn apply_provider_quota_loaded(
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

#[cfg(test)]
#[path = "local_events_tests.rs"]
mod tests;
