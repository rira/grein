use std::sync::Arc;

use tokio::sync::mpsc;

use crate::app::render_cache::{is_reconnect_timed_out, StatusNoticeKind};
use crate::app::{App, AppAction};
use crate::engine_port::{HydratedSession, ThreadMeta, TuiEngineEvent, TuiEnginePort};

use super::dispatch::{poll_metadata_for_stream_state, poll_metadata_to_local, RunnerLocalEvent};
use super::engine_events::{apply_hydrated_session, apply_thread_metadata};
use super::transcript_sync::prune_split_for_threads;
use super::tree_order::rebuild_tree_nodes;

fn sanitize_disconnect_reason(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect();
    let collapsed: Vec<&str> = cleaned.split_whitespace().collect();
    if collapsed.is_empty() {
        "connection lost".to_string()
    } else {
        collapsed.join(" ")
    }
}

pub fn handle_daemon_disconnected(app: &mut App, reason: String) {
    let sanitized = sanitize_disconnect_reason(&reason);
    let msg = if is_reconnect_timed_out(&sanitized) {
        format!("Background server disconnected ({sanitized})")
    } else {
        format!("Background server disconnected ({sanitized}) — reconnecting...")
    };
    app.daemon_disconnected = Some(sanitized);
    app.set_typed_notice(StatusNoticeKind::Warning, msg, None);
}

pub fn handle_daemon_reconnected(app: &mut App) {
    app.daemon_disconnected = None;
    app.pending_actions.push_back(AppAction::HydrateSession);
    app.interaction.status_notice = Some("Reconnected to background server".to_string());
}

pub(super) fn dispatch_hydrate_session(
    engine: Arc<dyn TuiEnginePort>,
    local_ev_tx: mpsc::UnboundedSender<RunnerLocalEvent>,
) {
    tokio::spawn(async move {
        match engine.hydrate_session().await {
            Ok(session) => {
                let active_tid = session.active_thread_id.clone();
                let (meta_res, subagents_res, races_res, snaps_res, inbox_res) = tokio::join!(
                    engine.thread_metadata(),
                    engine.list_subagents(),
                    engine.list_races(),
                    engine.list_snapshots((!active_tid.is_empty()).then_some(active_tid.as_str())),
                    engine.list_review_items(grein_core::ReviewInboxFilter::default()),
                );
                let meta = meta_res.unwrap_or_default();
                let _ = local_ev_tx.send(RunnerLocalEvent::SessionHydrated { session, meta });
                if let Ok(subagents) = subagents_res {
                    let _ = local_ev_tx.send(RunnerLocalEvent::SubagentsListed { subagents });
                }
                if let Ok(races) = races_res {
                    let _ = local_ev_tx.send(RunnerLocalEvent::RacesListed(races));
                }
                if !active_tid.is_empty() {
                    if let Ok(snapshots) = snaps_res {
                        let _ = local_ev_tx.send(RunnerLocalEvent::SnapshotsLoaded {
                            thread_id: active_tid,
                            snapshots,
                        });
                    }
                }
                if let Ok(items) = inbox_res {
                    let _ = local_ev_tx.send(RunnerLocalEvent::InboxItemsLoaded {
                        items,
                        seed_silently: true,
                    });
                }
            }
            Err(err) => {
                let _ = local_ev_tx.send(RunnerLocalEvent::SessionHydrationFailed {
                    err: err.to_string(),
                });
            }
        }
    });
}

#[allow(clippy::too_many_arguments)]
pub(super) fn dispatch_fork_branch(
    engine: Arc<dyn TuiEnginePort>,
    source_thread_id: String,
    title: Option<String>,
    parent_cwd: Option<String>,
    parent_workspace_root: Option<String>,
    local_ev_tx: mpsc::UnboundedSender<RunnerLocalEvent>,
    err_tx: mpsc::UnboundedSender<(Option<String>, String)>,
    skip_metadata_poll: bool,
) {
    tokio::spawn(async move {
        match engine
            .fork_branch(&source_thread_id, title.as_deref())
            .await
        {
            Ok(thread) => {
                let optimistic = ThreadMeta {
                    thread_id: thread.id.clone(),
                    parent_thread_id: Some(source_thread_id),
                    inherited_turn_count: 0,
                    merged: false,
                    kind: grein_core::ThreadKind::Agent,
                    cwd: parent_cwd,
                    git_branch: None,
                    git_remote: None,
                    git_dirty: 0,
                    custom_name: thread.custom_name.clone(),
                    agent_provider: thread.agent_provider.clone(),
                    workspace_root: parent_workspace_root,
                    ..ThreadMeta::default()
                };
                let _ = local_ev_tx.send(RunnerLocalEvent::OptimisticThreadMeta(optimistic));
                let _ = local_ev_tx.send(RunnerLocalEvent::Engine(TuiEngineEvent::ThreadCreated {
                    thread,
                }));
                poll_metadata_for_stream_state(engine.as_ref(), &local_ev_tx, skip_metadata_poll)
                    .await;
            }
            Err(err) => {
                let _ = err_tx.send((Some(source_thread_id), err.to_string()));
            }
        }
    });
}

pub(super) fn dispatch_fetch_autocomplete_context(
    engine: Arc<dyn TuiEnginePort>,
    cwd: Option<String>,
    generation: u64,
    local_ev_tx: mpsc::UnboundedSender<RunnerLocalEvent>,
) {
    tokio::spawn(async move {
        let (prompts_res, files_res) = tokio::join!(
            engine.list_recent_user_prompts(200),
            engine.list_workspace_files(cwd.as_deref()),
        );
        let _ = local_ev_tx.send(RunnerLocalEvent::AutocompleteContextLoaded {
            cwd,
            generation,
            prompts: prompts_res.unwrap_or_default(),
            files: files_res.unwrap_or_default(),
        });
    });
}

pub(super) fn dispatch_set_thread_cwd(
    engine: Arc<dyn TuiEnginePort>,
    thread_id: String,
    path: String,
    local_ev_tx: mpsc::UnboundedSender<RunnerLocalEvent>,
) {
    tokio::spawn(async move {
        match engine.set_thread_cwd(&thread_id, &path).await {
            Ok(resolved) => {
                let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                    "Working directory: {resolved}"
                )));
                poll_metadata_to_local(engine.as_ref(), &local_ev_tx).await;
                let _ = local_ev_tx.send(RunnerLocalEvent::ThreadCwdChanged {
                    thread_id,
                    path: resolved,
                });
            }
            Err(err) => {
                let _ =
                    local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!("cd failed: {err}")));
            }
        }
    });
}

pub(super) fn apply_autocomplete_context_loaded(
    app: &mut App,
    cwd: Option<String>,
    generation: u64,
    prompts: Vec<String>,
    files: Vec<String>,
) {
    if generation != app.composer.autocomplete_context_generation
        || cwd != app.effective_thread_cwd(&app.thread_store.active_thread_id)
    {
        return;
    }
    app.composer.last_autocomplete_cwd = cwd;
    app.composer.composer_history.seed_from_recent(&prompts);
    app.composer.autocomplete_recent_prompts = prompts;
    app.composer.autocomplete_workspace_files = files;
    app.sync_composer_completion();
}

pub fn apply_reconnected_session(app: &mut App, session: &HydratedSession, meta: Vec<ThreadMeta>) {
    let prev_active_id = app.thread_store.active_thread_id.clone();
    let prev_input = app.composer.input_buffer.clone();
    let prev_cursor = app.composer.cursor_position;
    let prev_focused_pane = app.interaction.focused_pane;
    let prev_sidebar_view = app.worktree_panel.sidebar_view;
    let prev_collapsed_threads = app.thread_store.collapsed_threads.clone();
    let prev_last_visited_child = app.thread_store.last_visited_child.clone();
    let prev_pending_attachments = app.composer.pending_attachments.clone();
    let prev_thread_pending_attachments = app.thread_store.thread_pending_attachments.clone();
    let was_editing_queued = app
        .composer
        .editing_queued
        .as_ref()
        .is_some_and(|e| e.thread_id == prev_active_id);
    let prev_split = app.split.clone();
    let live_runtime = super::engine_events::ReconnectRuntimeSnapshot::capture(app);

    apply_hydrated_session(app, session);
    if !meta.is_empty() {
        let _ = apply_thread_metadata(app, meta, false);
    } else {
        app.thread_store.rebuild_thread_index();
    }
    live_runtime.restore(app, session);

    app.worktree_panel.sidebar_view = prev_sidebar_view;
    app.thread_store.collapsed_threads = prev_collapsed_threads
        .into_iter()
        .filter(|id| app.thread_store.contains_thread(id))
        .collect();
    app.thread_store.last_visited_child = prev_last_visited_child
        .into_iter()
        .filter(|(k, v)| app.thread_store.contains_thread(k) && app.thread_store.contains_thread(v))
        .collect();
    app.thread_store.thread_pending_attachments = prev_thread_pending_attachments
        .into_iter()
        .filter(|(id, _)| app.thread_store.contains_thread(id))
        .collect();

    if !prev_active_id.is_empty() && app.thread_store.contains_thread(&prev_active_id) {
        if prev_active_id == app.thread_store.active_thread_id {
            app.composer.input_buffer = prev_input;
            app.composer.cursor_position = prev_cursor.min(app.composer.input_buffer.len());
            app.composer.pending_attachments = prev_pending_attachments;
            if was_editing_queued {
                app.restore_stashed_thread_draft(&prev_active_id);
            } else {
                app.thread_store.thread_drafts.remove(&prev_active_id);
                app.thread_store
                    .thread_pending_attachments
                    .remove(&prev_active_id);
            }
        } else {
            let hydrated_active = app.thread_store.active_thread_id.clone();
            app.composer.input_buffer = app
                .thread_store
                .thread_drafts
                .remove(&hydrated_active)
                .unwrap_or_default();
            app.composer.pending_attachments = app
                .thread_store
                .thread_pending_attachments
                .remove(&hydrated_active)
                .unwrap_or_default();
            let merged_input = if was_editing_queued {
                match app.thread_store.thread_drafts.remove(&prev_active_id) {
                    Some(stashed) if !stashed.is_empty() && !prev_input.is_empty() => {
                        format!("{stashed}\n\n{prev_input}")
                    }
                    Some(stashed) if !stashed.is_empty() => stashed,
                    _ => prev_input,
                }
            } else {
                prev_input
            };
            app.thread_store
                .thread_drafts
                .insert(prev_active_id.clone(), merged_input);
            if was_editing_queued {
                if !prev_pending_attachments.is_empty() {
                    app.thread_store
                        .thread_pending_attachments
                        .entry(prev_active_id.clone())
                        .or_default()
                        .extend(prev_pending_attachments);
                }
            } else if prev_pending_attachments.is_empty() {
                app.thread_store
                    .thread_pending_attachments
                    .remove(&prev_active_id);
            } else {
                app.thread_store
                    .thread_pending_attachments
                    .insert(prev_active_id.clone(), prev_pending_attachments);
            }
            app.switch_thread(&prev_active_id);
            app.composer.cursor_position = if was_editing_queued {
                app.composer.input_buffer.len()
            } else {
                prev_cursor.min(app.composer.input_buffer.len())
            };
        }
        app.interaction.focused_pane = prev_focused_pane;
        app.sync_focus_for_active_thread();
        rebuild_tree_nodes(app);
        app.select_active_thread_in_tree();
    } else {
        let hydrated_active = app.thread_store.active_thread_id.clone();
        app.composer.input_buffer = app
            .thread_store
            .thread_drafts
            .remove(&hydrated_active)
            .unwrap_or_default();
        app.composer.cursor_position = app.composer.input_buffer.len();
        app.composer.pending_attachments = app
            .thread_store
            .thread_pending_attachments
            .remove(&hydrated_active)
            .unwrap_or_default();
        rebuild_tree_nodes(app);
        app.select_active_thread_in_tree();
    }

    app.split = prune_split_for_threads(
        prev_split,
        &app.thread_store.threads,
        &app.thread_store.active_thread_id,
    );

    if app.daemon_disconnected.is_none() {
        app.interaction.status_notice = Some("Reconnected to background server".to_string());
    }
    let active = app.thread_store.active_thread_id.clone();
    app.maybe_request_pty_snapshot(&active);
    let terminal_ids: Vec<String> = app
        .thread_store
        .threads
        .iter()
        .filter(|t| app.is_terminal_thread(&t.id))
        .map(|t| t.id.clone())
        .collect();
    for tid in terminal_ids {
        app.maybe_request_pty_snapshot(&tid);
    }
    let cwd = app.effective_thread_cwd(&active);
    if cwd != app.composer.last_autocomplete_cwd {
        app.composer.autocomplete_workspace_files.clear();
        app.composer.composer_completion = None;
    }
    app.composer.last_autocomplete_cwd = cwd.clone();
    let already_queued = app.pending_actions.iter().any(|a| {
        matches!(
            a,
            AppAction::FetchAutocompleteContext { cwd: q, generation }
                if q == &cwd && *generation == app.composer.autocomplete_context_generation
        )
    });
    if !already_queued {
        app.queue_autocomplete_context_fetch(cwd);
    }
}

pub(super) fn dispatch_create_root_with_profile(
    engine: Arc<dyn TuiEnginePort>,
    title: Option<String>,
    cwd: Option<String>,
    profile_id: Option<String>,
    local_ev_tx: mpsc::UnboundedSender<RunnerLocalEvent>,
    err_tx: mpsc::UnboundedSender<(Option<String>, String)>,
    skip_metadata_poll: bool,
) {
    tokio::spawn(async move {
        match engine
            .create_root_with_profile(title.as_deref(), cwd.as_deref(), profile_id.as_deref())
            .await
        {
            Ok(thread) => {
                if cwd.is_some() || profile_id.is_some() {
                    let optimistic = ThreadMeta {
                        thread_id: thread.id.clone(),
                        kind: grein_core::ThreadKind::Agent,
                        cwd: cwd.clone(),
                        workspace_root: cwd,
                        custom_name: thread.custom_name.clone(),
                        agent_provider: thread.agent_provider.clone(),
                        profile_id,
                        ..ThreadMeta::default()
                    };
                    let _ = local_ev_tx.send(RunnerLocalEvent::OptimisticThreadMeta(optimistic));
                }
                let _ = local_ev_tx.send(RunnerLocalEvent::Engine(TuiEngineEvent::ThreadCreated {
                    thread,
                }));
                poll_metadata_for_stream_state(engine.as_ref(), &local_ev_tx, skip_metadata_poll)
                    .await;
            }
            Err(err) => {
                let _ = err_tx.send((None, err.to_string()));
            }
        }
    });
}

pub(super) fn dispatch_set_default_profile(
    engine: Arc<dyn TuiEnginePort>,
    profile_id: String,
    local_ev_tx: mpsc::UnboundedSender<RunnerLocalEvent>,
) {
    tokio::spawn(async move {
        if let Err(err) = engine.set_default_profile(&profile_id).await {
            let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                "Set default profile failed: {err}"
            )));
            return;
        }
        if let Ok(profiles) = engine.list_profiles().await {
            if !profiles.is_empty() {
                let _ = local_ev_tx.send(RunnerLocalEvent::ProfilesListed(profiles));
            }
        }
    });
}
