use tokio::sync::mpsc;

use crate::app::{find_config_option, match_config_choice, App, AppAction, UnreadBadge};
use crate::engine_port::{ThreadMeta, TuiEngineEvent};

use super::dispatch_loop::{cache_snapshot_options, handle_streamed_engine_event, RunnerDispatchState};
use super::dispatch::RunnerLocalEvent;
use super::engine_events::{apply_engine_event, apply_resumed_thread};
use super::reconnect;
use super::transcript_sync::{ensure_paragraph_break, sync_thread_blocks_md, with_thread_transcript_mut};
use super::tree_order::rebuild_tree_nodes as rebuild_nodes;

pub(super) fn process_streamed_engine_event(
    app: &mut App,
    event: TuiEngineEvent,
    dispatch_state: &mut RunnerDispatchState,
) {
    if let TuiEngineEvent::ThreadDeleted { ref thread_id, .. } = event {
        dispatch_state.requested_agent_options.remove(thread_id);
    }
    handle_streamed_engine_event(app, event, &mut dispatch_state.pending_local_merges);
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
                }
            } else {
                app.thread_store.thread_meta.insert(meta.thread_id.clone(), meta);
                let active = app.thread_store.active_thread_id.clone();
                app.unfold_ancestors_for(&active);
                rebuild_nodes(app);
                app.sync_focus_for_active_thread();
                app.maybe_request_pty_snapshot(&active);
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
                    thread_id,
                    agent_provider: Some(provider),
                    ..ThreadMeta::default()
                });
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
                app.composer.last_autocomplete_cwd = Some(path.clone());
            }
            app.set_positive_toast(format!("Switched worktree: {path}"));
            app.pending_actions
                .push_back(AppAction::FetchAutocompleteContext { cwd: Some(path) });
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
            prompts,
            files,
        } => {
            reconnect::apply_autocomplete_context_loaded(app, cwd, prompts, files);
        }
        RunnerLocalEvent::SessionHydrated { session, meta } => {
            dispatch_state.requested_agent_options.clear();
            reconnect::apply_reconnected_session(app, &session, meta);
        }
        RunnerLocalEvent::ClipboardPasted {
            prefer_image,
            primary,
            image,
            text,
            err,
        } => {
            dispatch_state.paste_deadline = None;
            app.apply_clipboard_pasted(prefer_image, primary, image, text, err);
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
            cache_snapshot_options(app, &snapshot);
            let tid = snapshot.thread_id.clone();
            app.record_agent_commands_note(&tid, &snapshot.available_commands);
        }
        RunnerLocalEvent::AgentOptionsHydrated { snapshot } => {
            cache_snapshot_options(app, &snapshot);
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
    }
}
