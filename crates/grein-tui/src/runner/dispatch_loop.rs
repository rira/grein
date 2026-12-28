use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use tokio::sync::mpsc;

use crate::app::{App, AppAction};
use crate::engine_port::{AgentOptionsSnapshot, PreferencesPort, TuiEngineEvent, TuiEnginePort};
use crate::link_opener::LinkOpenerPort;

use super::dispatch::{dispatch_action, RunnerLocalEvent};
use super::engine_events::apply_engine_event;

pub(super) struct RunnerDispatchPorts {
    pub(super) engine: Arc<dyn TuiEnginePort>,
    pub(super) preferences: Arc<dyn PreferencesPort>,
    pub(super) local_ev_tx: mpsc::UnboundedSender<RunnerLocalEvent>,
    pub(super) err_tx: mpsc::UnboundedSender<(Option<String>, String)>,
    pub(super) pty_write_tx: mpsc::Sender<(String, Vec<u8>)>,
    pub(super) mouse_capture: Option<super::MouseCaptureCallback>,
}

pub(super) const MAX_AGENT_OPTIONS_RETRIES: u8 = 3;
pub(super) const MAX_IN_FLIGHT_LINK_OPENS: usize = 4;

pub(super) struct LinkOpenLimiter(Arc<tokio::sync::Semaphore>);

impl Default for LinkOpenLimiter {
    fn default() -> Self {
        Self(Arc::new(tokio::sync::Semaphore::new(
            MAX_IN_FLIGHT_LINK_OPENS,
        )))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PendingLocalUserTurn {
    pub(super) queue_id: Option<String>,
    pub(super) raw_prompt: String,
    pub(super) attachment_count: usize,
}

#[derive(Default)]
pub(super) struct RunnerDispatchState {
    pub(super) pending_local_merges: HashMap<String, usize>,
    pub(super) fallback_applied_merges: HashMap<String, usize>,
    pub(super) pending_local_user_turns: HashMap<String, VecDeque<PendingLocalUserTurn>>,
    pub(super) local_to_server_queue_ids: HashMap<String, (String, String)>,
    pub(super) claimed_local_queue_ids: HashSet<String>,
    pub(super) deferred_pops: HashMap<String, String>,
    pub(super) deferred_edits: HashMap<String, (String, String)>,
    pub(super) in_flight_pop_queue_ids: HashSet<String>,
    pub(super) clipboard_tasks: Vec<tokio::task::JoinHandle<()>>,
    pub(super) link_open_limiter: LinkOpenLimiter,
    pub(super) native_copy_tail: Option<tokio::sync::oneshot::Receiver<()>>,
    pub(super) paste_token_seq: u64,
    pub(super) paste_deadline: Option<(u64, tokio::time::Instant)>,
    pub(super) requested_agent_options: HashSet<String>,
    pub(super) agent_options_retries: HashMap<String, (u8, std::time::Instant)>,
    pub(super) tasks: tokio::task::JoinSet<()>,
    pub(super) hydration_in_flight: bool,
    pub(super) hydration_retry_attempts: u8,
    pub(super) hydration_retry_at: Option<std::time::Instant>,
    pub(super) terminal_since_hydration: HashSet<String>,
}

fn spawn_open_link(
    link_opener: Arc<dyn LinkOpenerPort>,
    url: String,
    local_ev_tx: mpsc::UnboundedSender<RunnerLocalEvent>,
    _permit: tokio::sync::OwnedSemaphorePermit,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let _permit = _permit;
        let result = tokio::task::spawn_blocking(move || link_opener.open_url(&url)).await;
        match result {
            Ok(Ok(())) => {}
            Ok(Err(err)) => {
                let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                    "Open link failed: {err}"
                )));
            }
            Err(join_err) => {
                let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                    "Open link failed: {join_err}"
                )));
            }
        }
    })
}

pub(super) fn poll_completed_tasks(tasks: &mut tokio::task::JoinSet<()>, label: &str) {
    while let Some(res) = tasks.try_join_next() {
        if let Err(err) = res {
            if !err.is_cancelled() {
                tracing::error!(task_set = label, error = %err, "runner task failed");
            }
        }
    }
}

pub(super) async fn drain_tasks_with_logging(tasks: &mut tokio::task::JoinSet<()>, label: &str) {
    while let Some(res) = tasks.join_next().await {
        if let Err(err) = res {
            if !err.is_cancelled() {
                tracing::error!(task_set = label, error = %err, "runner task failed");
            }
        }
    }
}

pub(super) fn drain_pending_actions(
    app: &mut App,
    ports: &RunnerDispatchPorts,
    state: &mut RunnerDispatchState,
) {
    state.clipboard_tasks.retain(|h| !h.is_finished());
    poll_completed_tasks(&mut state.tasks, "dispatch");
    let preference_repo = app.services.preference_repo.clone();
    while let Some(action) = app.pending_actions.pop_front() {
        if let AppAction::SetMouseCapture(enabled) = action {
            if let Some(ref cb) = ports.mouse_capture {
                if let Err(err) = cb(enabled) {
                    let _ = ports
                        .local_ev_tx
                        .send(RunnerLocalEvent::StatusNotice(format!(
                            "Mouse capture failed: {err}"
                        )));
                }
            }
            continue;
        }
        if let AppAction::ExportExecutionTrace { path, spans } = action {
            let local_ev_tx = ports.local_ev_tx.clone();
            let count = spans.len();
            state.tasks.spawn(async move {
                let res = tokio::task::spawn_blocking(move || {
                    super::dispatch_trace::export_execution_trace_blocking(path, &spans)
                })
                .await;
                let msg = match res {
                    Ok(Ok(saved)) => format!("Exported {count} spans to {}", saved.display()),
                    Ok(Err(err)) => format!("Failed to export trace: {err}"),
                    Err(err) => format!("Failed to export trace: {err}"),
                };
                let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(msg));
            });
            continue;
        }
        if matches!(action, AppAction::HydrateSession) {
            state.hydration_in_flight = true;
            state.terminal_since_hydration.clear();
        }
        if let AppAction::OpenLink { url } = action {
            if let Ok(permit) = Arc::clone(&state.link_open_limiter.0).try_acquire_owned() {
                state.clipboard_tasks.push(spawn_open_link(
                    Arc::clone(&app.services.link_opener),
                    url,
                    ports.local_ev_tx.clone(),
                    permit,
                ));
            }
            continue;
        }
        if let AppAction::CopyToClipboard {
            kind,
            text,
            osc52_copied,
        } = action
        {
            let prev_done = state.native_copy_tail.take();
            let (done_tx, done_rx) = tokio::sync::oneshot::channel();
            state.native_copy_tail = Some(done_rx);
            state
                .clipboard_tasks
                .push(super::dispatch_clipboard::spawn_copy_to_clipboard(
                    Arc::clone(&app.services.clipboard),
                    kind,
                    text,
                    osc52_copied,
                    ports.local_ev_tx.clone(),
                    prev_done,
                    done_tx,
                ));
            continue;
        }
        if let AppAction::PasteClipboard {
            prefer_image,
            primary,
        } = action
        {
            state.paste_token_seq = state.paste_token_seq.wrapping_add(1);
            let paste_token = state.paste_token_seq;
            let target = app.take_pending_paste_target();
            state
                .clipboard_tasks
                .push(super::dispatch_clipboard::spawn_paste_clipboard(
                    Arc::clone(&app.services.clipboard),
                    prefer_image,
                    primary,
                    paste_token,
                    target,
                    ports.local_ev_tx.clone(),
                ));
            state.paste_deadline = Some((
                paste_token,
                tokio::time::Instant::now() + std::time::Duration::from_millis(500),
            ));
            continue;
        }
        if let AppAction::ReadPastedImagePath {
            path,
            fallback_text,
        } = action
        {
            let target = app.take_pending_paste_target();
            state
                .clipboard_tasks
                .push(super::dispatch_clipboard::spawn_read_image_path(
                    path,
                    fallback_text,
                    target,
                    ports.local_ev_tx.clone(),
                ));
            continue;
        }
        if let AppAction::ForkBranch {
            source_thread_id,
            title,
        } = action
        {
            let parent_cwd = app.effective_thread_cwd(&source_thread_id);
            let parent_workspace_root = app
                .thread_store
                .thread_meta
                .get(&source_thread_id)
                .and_then(|m| m.workspace_root.clone())
                .or_else(|| parent_cwd.clone());
            let skip_metadata_poll = app.daemon_disconnected.is_none()
                && ports.engine.broadcasts_metadata_on_mutations();
            super::reconnect::dispatch_fork_branch(
                Arc::clone(&ports.engine),
                source_thread_id,
                title,
                parent_cwd,
                parent_workspace_root,
                ports.local_ev_tx.clone(),
                ports.err_tx.clone(),
                skip_metadata_poll,
            );
            continue;
        }
        if let AppAction::ResetThreadSession { ref thread_id } = action {
            app.thread_store.cancelling_threads.remove(thread_id);
            state.agent_options_retries.remove(thread_id);
            super::local_events::clear_thread_queue_tracking(state, thread_id);
        } else if let AppAction::SwitchThreadProvider { ref thread_id, .. } = action {
            state.requested_agent_options.remove(thread_id);
            state.agent_options_retries.remove(thread_id);
        }
        if let AppAction::SendPrompt {
            ref thread_id,
            ref prompt,
        } = action
        {
            state.terminal_since_hydration.remove(thread_id);
            state
                .pending_local_user_turns
                .entry(thread_id.clone())
                .or_default()
                .push_back(PendingLocalUserTurn {
                    queue_id: None,
                    raw_prompt: prompt.clone(),
                    attachment_count: 0,
                });
        }
        if let AppAction::SendPromptWithAttachments {
            ref thread_id,
            ref prompt,
            ref attachments,
        } = action
        {
            state.terminal_since_hydration.remove(thread_id);
            state
                .pending_local_user_turns
                .entry(thread_id.clone())
                .or_default()
                .push_back(PendingLocalUserTurn {
                    queue_id: None,
                    raw_prompt: prompt.clone(),
                    attachment_count: attachments.len(),
                });
        }
        if let AppAction::EnqueuePrompt {
            thread_id,
            prompt,
            attachments,
        } = action
        {
            let local_id = app
                .thread_store
                .thread_queued_turns
                .get(&thread_id)
                .and_then(|items| {
                    items
                        .iter()
                        .find(|item| {
                            item.queue_id.starts_with("local-pending-")
                                && !state.claimed_local_queue_ids.contains(&item.queue_id)
                                && !state.local_to_server_queue_ids.contains_key(&item.queue_id)
                                && item.content == prompt
                                && item.attachment_count == attachments.len()
                        })
                        .or_else(|| {
                            items.iter().find(|item| {
                                item.queue_id.starts_with("local-pending-")
                                    && !state.claimed_local_queue_ids.contains(&item.queue_id)
                                    && !state.local_to_server_queue_ids.contains_key(&item.queue_id)
                            })
                        })
                        .map(|item| item.queue_id.clone())
                });
            if let Some(ref lid) = local_id {
                state.claimed_local_queue_ids.insert(lid.clone());
            }
            super::dispatch::dispatch_enqueue_prompt(
                Arc::clone(&ports.engine),
                thread_id,
                prompt,
                attachments,
                local_id,
                ports.local_ev_tx.clone(),
            );
            continue;
        }
        if let AppAction::PopQueuedPrompt {
            thread_id,
            queue_id,
        } = action
        {
            let resolved_queue_id = if queue_id.starts_with("local-pending-") {
                if let Some((_, server_id)) = state.local_to_server_queue_ids.get(&queue_id) {
                    server_id.clone()
                } else {
                    if state.in_flight_pop_queue_ids.insert(queue_id.clone()) {
                        state.deferred_pops.insert(queue_id, thread_id);
                    }
                    continue;
                }
            } else {
                queue_id
            };
            if !state
                .in_flight_pop_queue_ids
                .insert(resolved_queue_id.clone())
            {
                continue;
            }
            dispatch_action(
                Arc::clone(&ports.engine),
                Arc::clone(&ports.preferences),
                preference_repo.clone(),
                AppAction::PopQueuedPrompt {
                    thread_id,
                    queue_id: resolved_queue_id,
                },
                ports.local_ev_tx.clone(),
                ports.err_tx.clone(),
                &ports.pty_write_tx,
                app.daemon_disconnected.is_some(),
            );
            continue;
        }
        if let AppAction::EditQueuedPrompt {
            thread_id,
            queue_id,
            prompt,
        } = action
        {
            let resolved_queue_id = if queue_id.starts_with("local-pending-") {
                if let Some((_, server_id)) = state.local_to_server_queue_ids.get(&queue_id) {
                    rekey_pending_edit_original(app, &thread_id, &queue_id, server_id);
                    server_id.clone()
                } else {
                    state.deferred_edits.insert(queue_id, (thread_id, prompt));
                    continue;
                }
            } else {
                queue_id
            };
            spawn_edit_queued_prompt(
                Arc::clone(&ports.engine),
                thread_id,
                resolved_queue_id,
                prompt,
                ports.local_ev_tx.clone(),
            );
            continue;
        }
        if let AppAction::MergeBranch {
            ref source_thread_id,
            ..
        } = action
        {
            *state
                .pending_local_merges
                .entry(source_thread_id.clone())
                .or_default() += 1;
        }
        if let AppAction::FetchSubagentTranscript {
            thread_id,
            subagent_id,
        } = action
        {
            let key = (thread_id.clone(), subagent_id.clone());
            let fetch_seq = app
                .interaction
                .subagent_transcript_seqs
                .get(&key)
                .copied()
                .unwrap_or(0);
            let fetch_gen = app
                .interaction
                .subagent_transcript_generations
                .get(&key)
                .copied()
                .unwrap_or(0);
            let dispatch_id = app
                .interaction
                .subagent_fetch_in_flight_id
                .as_ref()
                .filter(|(k, _)| k == &key)
                .map(|(_, id)| *id)
                .or_else(|| {
                    app.interaction
                        .subagent_latest_dispatch_ids
                        .get(&key)
                        .copied()
                })
                .unwrap_or(0);
            dispatch_fetch_subagent_transcript(
                Arc::clone(&ports.engine),
                thread_id,
                subagent_id,
                fetch_seq,
                fetch_gen,
                dispatch_id,
                ports.local_ev_tx.clone(),
            );
            continue;
        }
        dispatch_action(
            Arc::clone(&ports.engine),
            Arc::clone(&ports.preferences),
            preference_repo.clone(),
            action,
            ports.local_ev_tx.clone(),
            ports.err_tx.clone(),
            &ports.pty_write_tx,
            app.daemon_disconnected.is_some(),
        );
    }
}

pub(super) fn cache_snapshot_options(app: &mut App, snapshot: &AgentOptionsSnapshot) {
    if !snapshot.config_options.is_empty() {
        apply_engine_event(
            app,
            TuiEngineEvent::AgentConfigUpdated {
                thread_id: snapshot.thread_id.clone(),
                config_options: snapshot.config_options.clone(),
            },
        );
    }
    if !snapshot.available_commands.is_empty() {
        apply_engine_event(
            app,
            TuiEngineEvent::AgentCommandsUpdated {
                thread_id: snapshot.thread_id.clone(),
                commands: snapshot.available_commands.clone(),
            },
        );
    }
}

pub(super) fn handle_streamed_engine_event(
    app: &mut App,
    event: TuiEngineEvent,
    pending_local_merges: &mut HashMap<String, usize>,
    fallback_applied_merges: &mut HashMap<String, usize>,
) {
    if let TuiEngineEvent::ThreadMerged { ref thread_id, .. } = event {
        if let Some(fb) = fallback_applied_merges.get_mut(thread_id) {
            if *fb > 0 {
                *fb -= 1;
                return;
            }
        }
        if let Some(cnt) = pending_local_merges.get_mut(thread_id) {
            if *cnt > 0 {
                *cnt -= 1;
            }
        }
    }
    apply_engine_event(app, event);
}

pub(super) fn dispatch_fetch_subagent_transcript(
    engine: Arc<dyn TuiEnginePort>,
    thread_id: String,
    subagent_id: String,
    fetch_seq: u64,
    fetch_gen: u64,
    dispatch_id: u64,
    local_ev_tx: mpsc::UnboundedSender<RunnerLocalEvent>,
) {
    tokio::spawn(async move {
        match engine.subagent_transcript(&thread_id, &subagent_id).await {
            Ok(snapshot) => {
                let _ = local_ev_tx.send(RunnerLocalEvent::SubagentTranscriptLoaded {
                    thread_id,
                    subagent_id,
                    snapshot,
                    fetch_seq,
                    fetch_gen,
                    dispatch_id,
                });
            }
            Err(err) => {
                let _ = local_ev_tx.send(RunnerLocalEvent::SubagentTranscriptLoaded {
                    thread_id,
                    subagent_id,
                    snapshot: None,
                    fetch_seq,
                    fetch_gen,
                    dispatch_id,
                });
                let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                    "Failed to load subagent transcript: {err}"
                )));
            }
        }
    });
}

fn is_queued_turn_missing_err(err: &std::io::Error) -> bool {
    if err.kind() == std::io::ErrorKind::NotFound {
        return true;
    }
    let lower = err.to_string().to_ascii_lowercase();
    lower.contains("not found")
        || lower.contains("already started")
        || lower.contains("no longer queued")
        || lower.contains("missing")
}

pub(super) fn rekey_pending_edit_original(
    app: &mut App,
    thread_id: &str,
    old_id: &str,
    new_id: &str,
) {
    if old_id == new_id {
        return;
    }
    if let Some(orig) = app
        .composer
        .pending_edit_originals
        .remove(&(thread_id.to_string(), old_id.to_string()))
    {
        app.composer
            .pending_edit_originals
            .entry((thread_id.to_string(), new_id.to_string()))
            .or_insert(orig);
    }
}

pub(super) fn handle_queued_prompt_edit_succeeded(
    app: &mut App,
    thread_id: String,
    queue_id: String,
) {
    app.composer
        .pending_edit_originals
        .remove(&(thread_id, queue_id));
}

pub(super) fn clear_stale_editing_queued(
    app: &mut App,
    thread_id: &str,
    removed_qid: Option<&str>,
    current_queued: Option<&[crate::engine_port::QueuedTurnSummary]>,
) {
    let is_stale = app.composer.editing_queued.as_ref().is_some_and(|edit| {
        edit.thread_id == thread_id
            && !edit.queue_id.starts_with("local-pending-")
            && (removed_qid == Some(edit.queue_id.as_str())
                || current_queued.is_some_and(|q| !q.iter().any(|i| i.queue_id == edit.queue_id)))
    });
    if is_stale {
        app.composer.editing_queued = None;
        app.restore_stashed_thread_draft(thread_id);
        app.set_persistent_notice("Queued turn already started — kept edits as draft");
    }
}

pub(super) fn handle_prompt_enqueue_failed(
    app: &mut App,
    dispatch_state: &mut RunnerDispatchState,
    thread_id: String,
    local_id: Option<String>,
    err: String,
) {
    if let Some(lid) = local_id {
        dispatch_state.deferred_pops.remove(&lid);
        let deferred_edit = dispatch_state.deferred_edits.remove(&lid);
        dispatch_state.claimed_local_queue_ids.remove(&lid);
        dispatch_state.in_flight_pop_queue_ids.remove(&lid);
        dispatch_state.local_to_server_queue_ids.remove(&lid);
        app.composer
            .pending_edit_originals
            .remove(&(thread_id.clone(), lid.clone()));
        let cleared_same_edit = app
            .composer
            .editing_queued
            .as_ref()
            .is_some_and(|e| e.thread_id == thread_id && e.queue_id == lid);
        if cleared_same_edit {
            app.composer.editing_queued = None;
            app.restore_stashed_thread_draft(&thread_id);
        }
        if let Some((edit_tid, edit_prompt)) = deferred_edit {
            let skip_dup =
                cleared_same_edit && edit_tid == thread_id && !app.composer.input_buffer.is_empty();
            if !skip_dup {
                restore_prompt_as_draft(app, &edit_tid, edit_prompt);
            }
        }
        let mut remove_key = false;
        if let Some(items) = app.thread_store.thread_queued_turns.get_mut(&thread_id) {
            items.retain(|i| i.queue_id != lid);
            remove_key = items.is_empty();
        }
        if remove_key {
            app.thread_store.thread_queued_turns.remove(&thread_id);
        }
    }
    super::local_events::apply_runner_error(app, Some(thread_id), err);
}

pub(super) fn handle_queued_prompt_pop_failed(
    app: &mut App,
    dispatch_state: &mut RunnerDispatchState,
    thread_id: String,
    queue_id: String,
    err: String,
) {
    dispatch_state.in_flight_pop_queue_ids.remove(&queue_id);
    for (lid, (tid, sid)) in &dispatch_state.local_to_server_queue_ids {
        if tid == &thread_id && sid == &queue_id {
            dispatch_state.in_flight_pop_queue_ids.remove(lid);
        }
    }
    app.set_persistent_notice(format!("Failed to recall queued prompt: {err}"));
}

pub(super) fn restore_prompt_as_draft(app: &mut App, thread_id: &str, prompt: String) {
    if prompt.is_empty() {
        return;
    }
    if thread_id == app.thread_store.active_thread_id && app.composer.editing_queued.is_none() {
        app.composer.input_buffer = if app.composer.input_buffer.is_empty() {
            prompt
        } else {
            format!("{prompt}\n\n{}", app.composer.input_buffer)
        };
        app.composer.cursor_position = app.composer.input_buffer.len();
        if !app.active_is_terminal() && !app.active_is_group() {
            app.set_focus(crate::app::FocusedPane::Composer);
        }
    } else {
        let existing = app
            .thread_store
            .thread_drafts
            .get(thread_id)
            .cloned()
            .unwrap_or_default();
        let next = if existing.is_empty() {
            prompt
        } else {
            format!("{prompt}\n\n{existing}")
        };
        app.thread_store
            .thread_drafts
            .insert(thread_id.to_string(), next);
    }
}

pub(super) fn handle_queued_prompt_edit_failed(
    app: &mut App,
    thread_id: String,
    queue_id: String,
    prompt: String,
    err: String,
) {
    if let Some(orig) = app
        .composer
        .pending_edit_originals
        .remove(&(thread_id.clone(), queue_id.clone()))
    {
        if let Some(item) = app
            .thread_store
            .thread_queued_turns
            .get_mut(&thread_id)
            .and_then(|items| items.iter_mut().find(|i| i.queue_id == queue_id))
        {
            item.content = orig;
        }
    }
    restore_prompt_as_draft(app, &thread_id, prompt);
    app.set_error_notice(format!(
        "Failed to edit queued prompt: {err} — kept edits as draft"
    ));
}

pub(super) fn spawn_edit_queued_prompt(
    engine: Arc<dyn TuiEnginePort>,
    thread_id: String,
    queue_id: String,
    prompt: String,
    local_ev_tx: mpsc::UnboundedSender<RunnerLocalEvent>,
) {
    tokio::spawn(async move {
        match engine
            .edit_queued_turn(&thread_id, &queue_id, &prompt)
            .await
        {
            Ok(()) => {
                let _ = local_ev_tx.send(RunnerLocalEvent::QueuedPromptEditSucceeded {
                    thread_id,
                    queue_id,
                });
            }
            Err(err) => {
                if is_queued_turn_missing_err(&err) {
                    let _ = local_ev_tx.send(RunnerLocalEvent::QueuedPromptPopped {
                        thread_id,
                        removed: crate::engine_port::RemovedQueuedTurn {
                            queue_id,
                            content: prompt,
                            attachments: Vec::new(),
                        },
                    });
                    let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(
                        "Queued turn already started — kept edits as draft".to_string(),
                    ));
                } else {
                    let _ = local_ev_tx.send(RunnerLocalEvent::QueuedPromptEditFailed {
                        thread_id,
                        queue_id,
                        prompt,
                        err: err.to_string(),
                    });
                }
            }
        }
    });
}

pub(super) fn handle_deferred_edit_on_enqueued(
    app: &mut App,
    state: &mut RunnerDispatchState,
    lid: &str,
    thread_id: &str,
    result: &crate::engine_port::EnqueueTurnResult,
    had_deferred_pop: bool,
) {
    if app
        .composer
        .editing_queued
        .as_ref()
        .is_some_and(|e| e.thread_id == thread_id && e.queue_id == lid)
    {
        if result.started || result.queue_id.is_empty() {
            app.composer.editing_queued = None;
            app.restore_stashed_thread_draft(thread_id);
            if !had_deferred_pop {
                let notice = if result.started {
                    "Queued turn already started — kept edits as draft"
                } else {
                    "Queued turn could not be confirmed — kept edits as draft"
                };
                app.set_persistent_notice(notice);
            }
        } else {
            if let Some(edit) = app.composer.editing_queued.as_mut() {
                edit.queue_id = result.queue_id.clone();
            }
        }
    }
    let Some((edit_tid, edit_prompt)) = state.deferred_edits.remove(lid) else {
        if result.started || result.queue_id.is_empty() {
            app.composer
                .pending_edit_originals
                .remove(&(thread_id.to_string(), lid.to_string()));
        } else {
            rekey_pending_edit_original(app, thread_id, lid, &result.queue_id);
        }
        return;
    };
    if result.started || result.queue_id.is_empty() {
        app.composer
            .pending_edit_originals
            .remove(&(edit_tid.clone(), lid.to_string()));
        if !had_deferred_pop {
            restore_prompt_as_draft(app, &edit_tid, edit_prompt);
            let notice = if result.started {
                "Queued turn already started — kept edits as draft"
            } else {
                "Queued turn could not be confirmed — kept edits as draft"
            };
            app.set_persistent_notice(notice);
        }
    } else if !had_deferred_pop && !result.queue_id.is_empty() {
        rekey_pending_edit_original(app, &edit_tid, lid, &result.queue_id);
        app.pending_actions.push_back(AppAction::EditQueuedPrompt {
            thread_id: edit_tid,
            queue_id: result.queue_id.clone(),
            prompt: edit_prompt,
        });
    } else if !had_deferred_pop && edit_tid == thread_id {
        app.composer
            .pending_edit_originals
            .remove(&(edit_tid.clone(), lid.to_string()));
        restore_prompt_as_draft(app, &edit_tid, edit_prompt);
        app.set_persistent_notice("Queued turn already started — kept edits as draft");
    } else if result.queue_id.is_empty() {
        app.composer
            .pending_edit_originals
            .remove(&(edit_tid, lid.to_string()));
    } else if let Some(orig) = app
        .composer
        .pending_edit_originals
        .remove(&(edit_tid.clone(), lid.to_string()))
    {
        if let Some(item) = app
            .thread_store
            .thread_queued_turns
            .get_mut(&edit_tid)
            .and_then(|items| {
                items
                    .iter_mut()
                    .find(|i| i.queue_id == result.queue_id || i.queue_id == lid)
            })
        {
            item.content = orig;
        }
    }
}
