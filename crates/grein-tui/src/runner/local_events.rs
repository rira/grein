use tokio::sync::mpsc;

use crate::app::render_cache::StatusNoticeKind;
use crate::app::{find_config_option, match_config_choice, App, AppAction, UnreadBadge};
use crate::engine_port::{ProviderQuotaSnapshot, ThreadMeta, TuiEngineEvent};

use super::dispatch_loop::{cache_snapshot_options, handle_streamed_engine_event, RunnerDispatchState};
use super::dispatch::RunnerLocalEvent;
use super::engine_events::{
    apply_engine_event, apply_resumed_thread, apply_thread_metadata, apply_user_turn_started,
};
use super::reconnect;
use super::transcript_sync::{
    ensure_paragraph_break, format_user_display_prompt, parse_anchors_for_transcript,
    strip_unconfirmed_user_turn_md, sync_thread_blocks_md, with_thread_transcript_mut,
};
use super::tree_order::rebuild_tree_nodes as rebuild_nodes;
use crate::transcript::ThreadTranscript;

fn raw_prompts_match(lhs: &str, rhs: &str, attachment_count: usize) -> bool {
    let l = lhs.trim();
    let r = rhs.trim();
    if l == r {
        return true;
    }
    if attachment_count > 0 {
        let placeholder = format!("[{attachment_count} image attachment(s)]");
        return (l.is_empty() || l == placeholder) && (r.is_empty() || r == placeholder);
    }
    false
}

pub(super) fn clear_thread_queue_tracking(
    dispatch_state: &mut RunnerDispatchState,
    thread_id: &str,
) {
    dispatch_state.requested_agent_options.remove(thread_id);
    dispatch_state.agent_options_retries.remove(thread_id);
    dispatch_state.pending_local_merges.remove(thread_id);
    dispatch_state.fallback_applied_merges.remove(thread_id);
    dispatch_state.pending_local_user_turns.remove(thread_id);
    dispatch_state
        .local_to_server_queue_ids
        .retain(|lid, (tid, sid)| {
            let drop = tid == thread_id;
            if drop {
                dispatch_state.claimed_local_queue_ids.remove(lid);
                dispatch_state.in_flight_pop_queue_ids.remove(lid);
                dispatch_state.in_flight_pop_queue_ids.remove(sid);
            }
            !drop
        });
    dispatch_state.deferred_pops.retain(|lid, tid| {
        let drop = tid == thread_id;
        if drop {
            dispatch_state.claimed_local_queue_ids.remove(lid);
            dispatch_state.in_flight_pop_queue_ids.remove(lid);
        }
        !drop
    });
    dispatch_state.deferred_edits.retain(|_, (tid, _)| tid != thread_id);
}

fn prune_queue_id_mapping(
    dispatch_state: &mut RunnerDispatchState,
    thread_id: &str,
    server_queue_id: &str,
) {
    dispatch_state
        .in_flight_pop_queue_ids
        .remove(server_queue_id);
    dispatch_state
        .local_to_server_queue_ids
        .retain(|lid, (tid, sid)| {
            let drop = tid == thread_id && sid == server_queue_id;
            if drop {
                dispatch_state.claimed_local_queue_ids.remove(lid);
                dispatch_state.deferred_pops.remove(lid);
                dispatch_state.deferred_edits.remove(lid);
                dispatch_state.in_flight_pop_queue_ids.remove(lid);
            }
            !drop
        });
}

fn cleanup_unconfirmed_local_user_turn(
    app: &mut App,
    thread_id: &str,
    raw_prompt: &str,
    attachment_count: usize,
) {
    let display = format_user_display_prompt(raw_prompt, attachment_count);
    let removed = app
        .thread_store
        .thread_blocks
        .get_mut(thread_id)
        .is_some_and(|blocks| blocks.remove_unconfirmed_local_user_turn(raw_prompt, &display));
    if !removed {
        return;
    }
    let blocks_empty = app
        .thread_store
        .thread_blocks
        .get(thread_id)
        .is_some_and(ThreadTranscript::is_empty);
    with_thread_transcript_mut(app, thread_id, |buf| {
        if blocks_empty {
            buf.clear();
        } else {
            strip_unconfirmed_user_turn_md(buf, raw_prompt, &display);
        }
    });
    sync_thread_blocks_md(app, thread_id);
    if thread_id == app.thread_store.active_thread_id {
        app.sync_anchors();
    } else {
        let anchors = app
            .thread_store
            .thread_transcripts
            .get(thread_id)
            .map(|t| parse_anchors_for_transcript(t))
            .unwrap_or_default();
        if let Some(thread) = app
            .thread_store
            .threads
            .iter_mut()
            .find(|t| t.id == thread_id)
        {
            thread.anchors = anchors;
        }
        rebuild_nodes(app);
    }
    app.render_cache.invalidate();
}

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
            && raw_prompts_match(&entry.raw_prompt, raw_prompt, attachment_count)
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
        TuiEngineEvent::TurnCompleted { thread_id, .. }
        | TuiEngineEvent::TurnCancelled { thread_id, .. }
        | TuiEngineEvent::ThreadError { thread_id, .. } => {
            dispatch_state.terminal_since_hydration.insert(thread_id.clone());
        }
        TuiEngineEvent::UserTurnStarted { thread_id, .. } => {
            dispatch_state.terminal_since_hydration.remove(thread_id);
        }
        TuiEngineEvent::ThreadStatusChanged { thread_id, status } if !matches!(status.as_str(), "idle" | "error") => {
            dispatch_state.terminal_since_hydration.remove(thread_id);
        }
        TuiEngineEvent::DaemonReconnected => {
            dispatch_state.hydration_retry_attempts = 0;
            dispatch_state.hydration_retry_at = None;
        }
        TuiEngineEvent::ThreadDeleted { thread_id, .. } => clear_thread_queue_tracking(dispatch_state, thread_id),
        _ => {}
    }
    if let TuiEngineEvent::ThreadMetadataUpdated { meta } = event {
        for orphan_id in apply_thread_metadata(app, meta, true) {
            clear_thread_queue_tracking(dispatch_state, &orphan_id);
        }
        return;
    }
    if let TuiEngineEvent::UserTurnStarted {
        thread_id,
        queue_id,
        user_node_id,
        content,
        attachment_count,
    } = event
    {
        if let Some(ref qid) = queue_id {
            prune_queue_id_mapping(dispatch_state, &thread_id, qid);
        }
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
    super::engine_events::flush_thread_stream_reveal(app, &target_thread);
    let removed_cancel = app.thread_store.cancelling_threads.remove(&target_thread);
    app.clear_cancelling_notice_for(&target_thread, removed_cancel.as_deref());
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
    if app.is_group_thread(&target_thread) {
        app.set_typed_notice(StatusNoticeKind::Error, format!("Error: {message}"), None);
    } else {
        app.set_persistent_notice(format!("Error: {message}"));
    }
    with_thread_transcript_mut(app, &target_thread, |buf| {
        ensure_paragraph_break(buf);
        buf.push_str(&format!("Error: {message}\n\n"));
    });
    let blocks = app
        .thread_store
        .thread_blocks
        .entry(target_thread.clone())
        .or_default();
    blocks.cancel_unfinished_tools();
    blocks.clear_active_user_turns();
    blocks.push_error(message);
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
    let Some(local_event) =
        super::local_events_snapshots::try_handle_snapshot_local_event(app, local_event)
    else {
        return;
    };
    match local_event {
        RunnerLocalEvent::Engine(event) => {
            if let TuiEngineEvent::ThreadDeleted { thread_id, .. } = &event {
                clear_thread_queue_tracking(dispatch_state, thread_id);
            } else if let TuiEngineEvent::ThreadMetadataUpdated { meta } = event {
                for orphan_id in apply_thread_metadata(app, meta, true) {
                    clear_thread_queue_tracking(dispatch_state, &orphan_id);
                }
                return;
            }
            apply_engine_event(app, event);
        }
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
            if notice.starts_with("Copied ") || notice.starts_with("Exported ") {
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
        RunnerLocalEvent::WorktreeDiffStatsLoaded(stats) => {
            app.apply_worktree_diff_stats(stats);
        }
        RunnerLocalEvent::WorktreesPruned(summary) => {
            let msg = if summary.trim().is_empty() {
                "Pruned stale worktrees".to_string()
            } else {
                summary
            };
            app.set_positive_toast(msg);
        }
        RunnerLocalEvent::ThreadCwdChanged { thread_id, path } => {
            super::reconnect_helpers::apply_thread_cwd_changed(app, thread_id, path);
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
            super::reconnect_helpers::handle_session_hydrated(app, dispatch_state, &session, meta);
        }
        RunnerLocalEvent::SessionHydrationFailed { err } => {
            super::reconnect_helpers::handle_hydration_failed(app, dispatch_state, err);
        }
        RunnerLocalEvent::ClipboardPasted {
            token, target, prefer_image, primary, image, text, err,
        } => {
            if dispatch_state.paste_deadline.is_some_and(|(active_token, _)| active_token == token) {
                dispatch_state.paste_deadline = None;
            }
            if let Some(target) = target {
                app.apply_clipboard_pasted_for_target(&target, prefer_image, primary, image, text, err);
            } else {
                app.apply_clipboard_pasted(prefer_image, primary, image, text, err);
            }
        }
        RunnerLocalEvent::PastedImagePathResolved {
            target, image, fallback_text, err,
        } => {
            app.apply_pasted_image_path_for_target(&target, image, &fallback_text, err);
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
            fetch_seq,
            fetch_gen,
            dispatch_id,
        } => {
            app.apply_subagent_transcript_loaded_at(
                &thread_id,
                &subagent_id,
                snapshot,
                Some((fetch_seq, fetch_gen, dispatch_id)),
            );
        }
        RunnerLocalEvent::ExecutionTraceLoaded { thread_id, spans } => {
            app.apply_execution_spans_loaded(&thread_id, spans);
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
                                && raw_prompts_match(&e.raw_prompt, &raw_prompt, attachment_count)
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
                cleanup_unconfirmed_local_user_turn(
                    app,
                    &thread_id,
                    &raw_prompt,
                    attachment_count,
                );
                let has_active_turn = app
                    .thread_store
                    .thread_blocks
                    .get(&thread_id)
                    .is_some_and(|blocks| {
                        blocks.blocks.iter().any(|b| {
                            matches!(
                                b,
                                crate::transcript::TranscriptBlock::UserTurn {
                                    status: crate::transcript::UserTurnStatus::Active,
                                    ..
                                }
                            )
                        })
                    })
                    || app
                        .thread_store
                        .thread_active_tools
                        .get(&thread_id)
                        .is_some_and(|tools| !tools.is_empty());
                if !has_active_turn
                    && app
                        .thread_store
                        .thread_statuses
                        .get(&thread_id)
                        .is_some_and(|s| s == "streaming")
                {
                    app.thread_store
                        .thread_statuses
                        .insert(thread_id.clone(), "idle".to_string());
                    app.thread_store.thread_turn_started_ms.remove(&thread_id);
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
            cleanup_unconfirmed_local_user_turn(app, &thread_id, &raw_prompt, attachment_count);
            apply_runner_error(app, Some(thread_id), err);
        }
        RunnerLocalEvent::PromptEnqueued {
            thread_id,
            local_id,
            result,
        } => {
            if let Some(lid) = local_id {
                let deferred_thread = dispatch_state.deferred_pops.remove(&lid);
                super::dispatch_loop::handle_deferred_edit_on_enqueued(app, dispatch_state, &lid, &thread_id, &result, deferred_thread.is_some());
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
        RunnerLocalEvent::PromptEnqueueFailed { thread_id, local_id, err } => {
            super::dispatch_loop::handle_prompt_enqueue_failed(app, dispatch_state, thread_id, local_id, err);
        }
        RunnerLocalEvent::QueuedPromptPopped { thread_id, removed } => {
            prune_queue_id_mapping(dispatch_state, &thread_id, &removed.queue_id);
            app.composer.pending_edit_originals.remove(&(thread_id.clone(), removed.queue_id.clone()));
            let cleared_same_edit = app.composer.editing_queued.as_ref().is_some_and(|e| e.thread_id == thread_id && e.queue_id == removed.queue_id);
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
            let apply_to_composer =
                thread_id == app.thread_store.active_thread_id && app.composer.editing_queued.is_none();
            if apply_to_composer {
                let already_in_buffer = cleared_same_edit
                    && !removed.content.is_empty()
                    && (app.composer.input_buffer == removed.content
                        || app.composer.input_buffer.ends_with(&format!("\n\n{}", removed.content)));
                let had_draft =
                    !app.composer.input_buffer.is_empty() || !app.composer.pending_attachments.is_empty();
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
                app.thread_store.thread_drafts.insert(thread_id.clone(), combined);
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
        RunnerLocalEvent::QueuedPromptPopFailed { thread_id, queue_id, err } => {
            super::dispatch_loop::handle_queued_prompt_pop_failed(app, dispatch_state, thread_id, queue_id, err);
        }
        RunnerLocalEvent::QueuedPromptEditSucceeded { thread_id, queue_id } => {
            super::dispatch_loop::handle_queued_prompt_edit_succeeded(app, thread_id, queue_id);
        }
        RunnerLocalEvent::QueuedPromptEditFailed { thread_id, queue_id, prompt, err } => {
            super::dispatch_loop::handle_queued_prompt_edit_failed(app, thread_id, queue_id, prompt, err);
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
        RunnerLocalEvent::SnapshotsLoaded { .. }
        | RunnerLocalEvent::SnapshotCreated(_)
        | RunnerLocalEvent::SnapshotDiffLoaded { .. }
        | RunnerLocalEvent::SnapshotDiffFailed { .. }
        | RunnerLocalEvent::SnapshotRewoundAndForked(_)
        | RunnerLocalEvent::SnapshotRestored(_)
        | RunnerLocalEvent::SnapshotPinUpdated { .. } => {}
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
#[cfg(test)]
#[path = "local_events_queue_tests.rs"]
mod queue_tests;
