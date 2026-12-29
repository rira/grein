use std::path::Path;

use grein_acp::{
    AcpConfigOption as AcpRawConfigOption, AcpSlashCommand, AcpUsage, ToolInvocationRequest,
};
use grein_core::model::{ThreadId, ThreadStatus};
use grein_core::port::dto::{AgentConfigOption, AgentSlashCommand, EngineStreamEvent};

use tokio::sync::oneshot;

use super::super::types::{
    acp_config_option_to_core, extract_model_mode_effort_from_options, is_mode_option,
    is_model_option, merge_updated_config_options, EngineError,
};
use super::listener::ListenerContext;
use super::listener_unsolicited::TurnPhase;
use super::{EngineRuntime, SessionListenerCmd};

impl ListenerContext {
    pub(super) fn apply_config_options_update(&self, config_options: Vec<AcpRawConfigOption>) {
        let incoming: Vec<AgentConfigOption> = config_options
            .iter()
            .map(acp_config_option_to_core)
            .collect();
        let mut emit_opts = None;
        let mut emit_meta = None;
        if let Ok(mut state) = self.runtime.lock() {
            if let Some(entry) = state.active_acp_sessions.get_mut(&self.thread_id) {
                if entry.session_id == self.session_id {
                    let (merged, next_legacy_model, next_legacy_mode) =
                        merge_updated_config_options(
                            &entry.config_options,
                            incoming,
                            entry.has_legacy_model,
                            entry.has_legacy_mode,
                        );
                    entry.has_legacy_model = next_legacy_model;
                    entry.has_legacy_mode = next_legacy_mode;
                    let (new_model, new_mode, new_effort) = extract_model_mode_effort_from_options(
                        &merged,
                        entry.model.clone(),
                        entry.mode.clone(),
                        entry.effort.clone(),
                    );
                    let meta_changed = new_model != entry.model
                        || new_mode != entry.mode
                        || new_effort != entry.effort;
                    entry.config_options = merged.clone();
                    entry.model = new_model.clone();
                    entry.mode = new_mode.clone();
                    entry.effort = new_effort.clone();
                    emit_opts = Some(merged);
                    if meta_changed
                        || new_model.is_some()
                        || new_mode.is_some()
                        || new_effort.is_some()
                    {
                        emit_meta = Some((new_model, new_mode, new_effort));
                    }
                }
            }
        }
        if let Some(config_options) = emit_opts {
            self.runtime
                .emit_tui(EngineStreamEvent::AgentConfigUpdated {
                    thread_id: self.thread_id.clone(),
                    config_options,
                });
        }
        if let Some((model, mode, effort)) = emit_meta {
            self.runtime.emit_tui(EngineStreamEvent::AgentMetaUpdated {
                thread_id: self.thread_id.clone(),
                model,
                mode,
                effort,
            });
        }
    }

    pub(super) async fn apply_available_commands_update(&self, commands: Vec<AcpSlashCommand>) {
        let acp_cmds: Vec<AgentSlashCommand> = commands
            .into_iter()
            .map(|c| AgentSlashCommand {
                name: c.name,
                description: c.description,
                arg_hint: c.arg_hint,
            })
            .collect();
        let provider_hint = self.runtime.lock().ok().and_then(|state| {
            state
                .active_acp_sessions
                .get(&self.thread_id)
                .filter(|e| e.session_id == self.session_id)
                .map(|e| e.provider_id.clone())
                .filter(|id| !id.eq_ignore_ascii_case("default"))
        });
        let workspace_cwd = self
            .runtime
            .storage
            .get_thread(&self.tid)
            .ok()
            .flatten()
            .map(|t| self.runtime.resolve_thread_cwd(&t))
            .or_else(|| Some(self.runtime.cwd.clone()));
        let discovered = self
            .runtime
            .discover_local_commands(provider_hint, workspace_cwd)
            .await;
        let merged = crate::skills_discovery::merge_available_commands(acp_cmds, discovered);
        let mut updated = false;
        if let Ok(mut state) = self.runtime.lock() {
            if let Some(entry) = state.active_acp_sessions.get_mut(&self.thread_id) {
                if entry.session_id == self.session_id {
                    entry.available_commands = merged.clone();
                    updated = true;
                }
            }
        }
        if updated {
            self.runtime
                .emit_tui(EngineStreamEvent::AgentCommandsUpdated {
                    thread_id: self.thread_id.clone(),
                    commands: merged,
                });
            let notify = self.runtime.lock().ok().and_then(|mut state| {
                let entry = state.active_acp_sessions.get_mut(&self.thread_id)?;
                if entry.session_id != self.session_id {
                    return None;
                }
                entry.commands_settled = true;
                Some(std::sync::Arc::clone(&entry.commands_notify))
            });
            if let Some(notify) = notify {
                notify.notify_waiters();
            }
        }
    }

    pub(super) fn apply_single_meta_update(
        &self,
        new_value: &str,
        matches_opt: fn(&AgentConfigOption) -> bool,
        is_mode: bool,
    ) {
        if new_value.trim().is_empty() {
            return;
        }
        let mut updated_meta = None;
        let mut updated_opts = None;
        if let Ok(mut state) = self.runtime.lock() {
            if let Some(entry) = state.active_acp_sessions.get_mut(&self.thread_id) {
                if entry.session_id == self.session_id {
                    let mut changed_opt = false;
                    for opt in &mut entry.config_options {
                        if matches_opt(opt) && opt.current_value != new_value {
                            opt.current_value = new_value.to_string();
                            changed_opt = true;
                        }
                    }
                    let (model_arg, mode_arg) = if is_mode {
                        (entry.model.clone(), Some(new_value.to_string()))
                    } else {
                        (Some(new_value.to_string()), entry.mode.clone())
                    };
                    let (model, mode, effort) = extract_model_mode_effort_from_options(
                        &entry.config_options,
                        model_arg,
                        mode_arg,
                        entry.effort.clone(),
                    );
                    entry.model = model.clone();
                    entry.mode = mode.clone();
                    entry.effort = effort.clone();
                    updated_meta = Some((model, mode, effort));
                    if changed_opt {
                        updated_opts = Some(entry.config_options.clone());
                    }
                }
            }
        }
        if let Some((model, mode, effort)) = updated_meta {
            self.runtime.emit_tui(EngineStreamEvent::AgentMetaUpdated {
                thread_id: self.thread_id.clone(),
                model,
                mode,
                effort,
            });
        }
        if let Some(config_options) = updated_opts {
            self.runtime
                .emit_tui(EngineStreamEvent::AgentConfigUpdated {
                    thread_id: self.thread_id.clone(),
                    config_options,
                });
        }
    }

    pub(super) fn apply_mode_update(&self, current_mode_id: &str) {
        self.apply_single_meta_update(current_mode_id, is_mode_option, true);
    }

    pub(super) fn apply_model_update(&self, model_id: &str) {
        self.apply_single_meta_update(model_id, is_model_option, false);
    }

    fn abort_solicited_with_reason(
        &mut self,
        ack_tx: tokio::sync::oneshot::Sender<bool>,
        reason: &str,
    ) {
        let already_emitted = matches!(
            self.phase,
            TurnPhase::Idle {
                last_solicited_error_emitted: true,
                ..
            } | TurnPhase::Idle {
                last_solicited_completed_emitted: true,
                ..
            }
        );
        let (_, cancel_task) = self.cancel_pending_permissions();
        self.user_chunk_buf.clear();
        self.unsolicited_tracker.reset();
        if !already_emitted {
            self.tool_tracker.fail_active_subagents(
                &self.runtime,
                self.subagent_observer.as_ref(),
                &self.thread_id,
                reason,
                false,
            );
        }
        self.phase = TurnPhase::idle();
        spawn_ack_after_cancel(cancel_task, ack_tx, already_emitted);
    }

    fn finish_permission_wait(&mut self, session_id: &str, restore_waiting_status: bool) {
        if self.awaiting_permission
            && self.session_id == session_id
            && !self.runtime.has_pending_permission_for(&self.thread_id)
            && !self.runtime.startup_cancels.is_cancelled(&self.thread_id)
        {
            self.awaiting_permission = false;
            if restore_waiting_status {
                let is_perm_required = self
                    .runtime
                    .storage
                    .get_thread(&self.tid)
                    .ok()
                    .flatten()
                    .is_some_and(|t| t.status == ThreadStatus::PermissionRequired);
                if is_perm_required {
                    let _ = self
                        .runtime
                        .storage
                        .update_thread_status(&self.tid, ThreadStatus::Streaming);
                    self.runtime
                        .emit_tui(EngineStreamEvent::ThreadStatusChanged {
                            thread_id: self.thread_id.clone(),
                            status: "waiting".to_string(),
                        });
                }
            }
            self.arm_unsolicited_quiet();
        }
    }
}

pub(super) const PERMISSION_CANCEL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);
pub(super) const LISTENER_CANCEL_ACK_TIMEOUT: std::time::Duration =
    std::time::Duration::from_millis(2500);
pub(super) const MAX_EVENT_DRAIN_SLICE: std::time::Duration = std::time::Duration::from_millis(50);

pub(super) fn is_turn_starting_cmd(cmd: &SessionListenerCmd) -> bool {
    matches!(
        cmd,
        SessionListenerCmd::PrepareSolicited { .. } | SessionListenerCmd::StartSolicited { .. }
    )
}

pub(super) enum DrainCmdsOutcome {
    Continue,
    CmdDisconnected,
}

pub(super) fn drain_ready_cmds(
    ctx: &mut ListenerContext,
    cmd_rx: &mut tokio::sync::mpsc::UnboundedReceiver<SessionListenerCmd>,
    pending_cmds: &mut std::collections::VecDeque<SessionListenerCmd>,
    consecutive_events: &mut usize,
    deferred_event_drain_count: &mut usize,
    event_slice_started: &mut Option<tokio::time::Instant>,
) -> DrainCmdsOutcome {
    loop {
        match cmd_rx.try_recv() {
            Ok(
                cmd @ (SessionListenerCmd::AbortSolicited { .. }
                | SessionListenerCmd::CancelSolicited { .. }),
            ) => {
                let had_deferred = pending_cmds.iter().any(is_turn_starting_cmd);
                pending_cmds.retain(|c| !is_turn_starting_cmd(c));
                if ctx.phase.is_solicited() || !had_deferred {
                    ctx.handle_cmd(cmd);
                } else {
                    match cmd {
                        SessionListenerCmd::AbortSolicited { ack_tx }
                        | SessionListenerCmd::CancelSolicited { ack_tx } => {
                            let _ = ack_tx.send(false);
                        }
                        _ => {}
                    }
                }
                if !pending_cmds.iter().any(is_turn_starting_cmd) {
                    while let Some(rem) = pending_cmds.pop_front() {
                        ctx.handle_cmd(rem);
                    }
                    *deferred_event_drain_count = 0;
                    *consecutive_events = 0;
                    *event_slice_started = None;
                }
            }
            Ok(cmd)
                if is_turn_starting_cmd(&cmd) || matches!(cmd, SessionListenerCmd::SyncLeaf(_)) =>
            {
                if matches!(cmd, SessionListenerCmd::SyncLeaf(_))
                    && !pending_cmds.iter().any(is_turn_starting_cmd)
                {
                    ctx.handle_cmd(cmd);
                } else {
                    pending_cmds.push_back(cmd);
                }
            }
            Ok(immediate_cmd) => {
                ctx.handle_cmd(immediate_cmd);
            }
            Err(tokio::sync::mpsc::error::TryRecvError::Disconnected) => {
                pending_cmds.clear();
                return DrainCmdsOutcome::CmdDisconnected;
            }
            Err(tokio::sync::mpsc::error::TryRecvError::Empty) => {
                return DrainCmdsOutcome::Continue;
            }
        }
    }
}

pub(super) fn drain_pending_permissions_for_thread(
    state: &mut super::EngineState,
    thread_id: &str,
    session_id: Option<&str>,
) -> Vec<(String, super::PendingPermissionRecord)> {
    let keys: Vec<String> = state
        .pending_permissions
        .iter()
        .filter(|(_, rec)| {
            rec.thread_id == thread_id || session_id == Some(rec.session_id.as_str())
        })
        .map(|(k, _)| k.clone())
        .collect();
    keys.into_iter()
        .filter_map(|k| state.pending_permissions.remove(&k).map(|rec| (k, rec)))
        .collect()
}

pub(super) fn spawn_ack_after_cancel<T: Send + 'static>(
    cancel_task: Option<tokio::task::JoinHandle<()>>,
    ack_tx: oneshot::Sender<T>,
    payload: T,
) {
    if let Some(task) = cancel_task {
        tokio::spawn(async move {
            if let Err(err) = task.await {
                tracing::warn!(error = %err, "permission cancel task failed");
            }
            let _ = ack_tx.send(payload);
        });
    } else {
        let _ = ack_tx.send(payload);
    }
}

pub(super) fn cancel_drained_permissions(
    runtime: &EngineRuntime,
    thread_id: &str,
    drained: Vec<(String, super::PendingPermissionRecord)>,
) -> Option<tokio::task::JoinHandle<()>> {
    if drained.is_empty() {
        return None;
    }
    let mut cleared_threads = vec![thread_id.to_string()];
    for (key, rec) in &drained {
        runtime
            .span_collector
            .on_permission_resolved(&rec.thread_id, key, false, None);
        if !cleared_threads.iter().any(|tid| tid == &rec.thread_id) {
            cleared_threads.push(rec.thread_id.clone());
        }
    }
    for tid in cleared_threads {
        runtime.emit_tui(EngineStreamEvent::PermissionsCleared { thread_id: tid });
    }
    Some(tokio::spawn(async move {
        let mut tasks = tokio::task::JoinSet::new();
        for (key, rec) in drained {
            tasks.spawn(async move {
                match tokio::time::timeout(
                    PERMISSION_CANCEL_TIMEOUT,
                    rec.driver.respond_permission(rec.json_rpc_id, None),
                )
                .await
                {
                    Ok(Ok(())) => {}
                    Ok(Err(err)) => tracing::warn!(
                        request_id = %key,
                        error = %err,
                        "failed to cancel pending permission"
                    ),
                    Err(_) => tracing::warn!(
                        request_id = %key,
                        "timed out cancelling pending permission"
                    ),
                }
            });
        }
        while let Some(res) = tasks.join_next().await {
            if let Err(err) = res {
                tracing::warn!(error = %err, "permission cancel subtask panicked");
            }
        }
    }))
}

impl ListenerContext {
    pub(super) fn cancel_pending_permissions(
        &mut self,
    ) -> (usize, Option<tokio::task::JoinHandle<()>>) {
        self.awaiting_permission = false;
        let drained = self
            .runtime
            .lock()
            .map(|mut state| {
                drain_pending_permissions_for_thread(
                    &mut state,
                    &self.thread_id,
                    Some(&self.session_id),
                )
            })
            .unwrap_or_default();
        let count = drained.len();
        let handle = cancel_drained_permissions(&self.runtime, &self.thread_id, drained);
        (count, handle)
    }

    pub(super) fn handle_cmd(&mut self, cmd: SessionListenerCmd) {
        match cmd {
            SessionListenerCmd::PrepareSolicited { reply_tx } => {
                let mut cancel_task = None;
                if matches!(self.phase, TurnPhase::Unsolicited { .. }) || self.awaiting_permission {
                    let (drained, task) = self.cancel_pending_permissions();
                    cancel_task = task;
                    if let TurnPhase::Unsolicited {
                        accumulated_text,
                        streaming_emitted,
                        wakeup_active,
                        ..
                    } = &self.phase
                    {
                        let should_finalize = !accumulated_text.trim().is_empty()
                            || *streaming_emitted
                            || *wakeup_active;
                        if should_finalize {
                            self.finalize_unsolicited();
                        } else {
                            self.unsolicited_tracker.reset();
                            self.phase = TurnPhase::idle();
                            if drained > 0 {
                                self.emit_idle_reconcile_status();
                            }
                        }
                    } else if drained > 0 && !matches!(self.phase, TurnPhase::Solicited { .. }) {
                        self.emit_idle_reconcile_status();
                    }
                }
                if let Ok(Some(t)) = self.runtime.storage.get_thread(&self.tid) {
                    self.current_leaf_id = t.active_leaf_id;
                }
                let leaf = self.current_leaf_id;
                spawn_ack_after_cancel(cancel_task, reply_tx, leaf);
            }
            SessionListenerCmd::StartSolicited {
                user_node_id,
                done_tx,
                ack_tx,
            } => {
                let cancel_task = if matches!(self.phase, TurnPhase::Unsolicited { .. })
                    || self.awaiting_permission
                {
                    self.cancel_pending_permissions().1
                } else {
                    None
                };
                self.solicited_turn_seq += 1;
                self.current_leaf_id = user_node_id;
                self.awaiting_permission = false;
                self.user_chunk_buf.clear();
                self.unsolicited_tracker.reset();
                self.runtime.prune_terminal_subagents(&self.thread_id);
                self.tool_tracker.on_start_solicited(
                    &self.runtime,
                    self.subagent_observer.as_ref(),
                    &self.thread_id,
                );
                self.phase = TurnPhase::Solicited {
                    done_tx: Some(done_tx),
                    accumulated_text: String::new(),
                    streaming_emitted: false,
                };
                spawn_ack_after_cancel(cancel_task, ack_tx, ());
            }
            SessionListenerCmd::AbortSolicited { ack_tx } => {
                self.abort_solicited_with_reason(ack_tx, "turn aborted");
            }
            SessionListenerCmd::CancelSolicited { ack_tx } => {
                self.abort_solicited_with_reason(ack_tx, "cancelled");
            }
            SessionListenerCmd::CancelUnsolicited { ack_tx } => {
                self.cancel_unsolicited_if_active(ack_tx);
            }
            SessionListenerCmd::RestoreWaitingAfterPermission { session_id } => {
                self.finish_permission_wait(&session_id, true);
            }
            SessionListenerCmd::RearmUnsolicitedAfterPermission { session_id } => {
                let is_unsolicited = matches!(self.phase, TurnPhase::Unsolicited { .. });
                self.finish_permission_wait(&session_id, is_unsolicited);
            }
            SessionListenerCmd::SyncLeaf(leaf_id) => {
                self.current_leaf_id = leaf_id;
            }
        }
    }

    pub(super) fn handle_stream_closed(&mut self) {
        self.awaiting_permission = false;
        self.user_chunk_buf.clear();
        self.unsolicited_tracker.reset();
        if let Ok(mut state) = self.runtime.lock() {
            EngineRuntime::prune_pending_permissions_locked(
                &mut state,
                None,
                Some(&self.session_id),
            );
            if let Some(entry) = state.active_acp_sessions.get(&self.thread_id) {
                if entry.session_id == self.session_id {
                    entry.commands_notify.notify_waiters();
                }
            }
        }
        match std::mem::replace(&mut self.phase, TurnPhase::idle()) {
            TurnPhase::Solicited { mut done_tx, .. } => {
                let msg = "ACP stream closed before PromptCompleted".to_string();
                self.runtime
                    .mark_thread_error(self.tid, &self.thread_id, &msg);
                self.tool_tracker.fail_active_subagents(
                    &self.runtime,
                    self.subagent_observer.as_ref(),
                    &self.thread_id,
                    &msg,
                    true,
                );
                if let Some(tx) = done_tx.take() {
                    let _ = tx.send(Err(EngineError::Transport(msg)));
                }
            }
            TurnPhase::Unsolicited {
                accumulated_text,
                streaming_emitted,
                wakeup_active,
                ..
            } if !accumulated_text.trim().is_empty() || streaming_emitted || wakeup_active => {
                self.finalize_unsolicited_text(accumulated_text);
                self.tool_tracker.fail_active_subagents(
                    &self.runtime,
                    self.subagent_observer.as_ref(),
                    &self.thread_id,
                    "ACP stream closed",
                    true,
                );
            }
            TurnPhase::Unsolicited { .. } | TurnPhase::Idle { .. } => {
                self.tool_tracker.fail_active_subagents(
                    &self.runtime,
                    self.subagent_observer.as_ref(),
                    &self.thread_id,
                    "ACP stream closed",
                    true,
                );
            }
        }
        self.runtime.reconcile_parent_idle(&self.thread_id, true);
        self.runtime
            .span_collector
            .on_stream_closed(&self.thread_id);
    }

    pub(super) fn push_stream_text(&mut self, text: String) {
        self.awaiting_permission = false;
        self.record_unsolicited_wakeup();
        match &mut self.phase {
            TurnPhase::Solicited {
                accumulated_text,
                streaming_emitted,
                ..
            } => {
                if !*streaming_emitted {
                    *streaming_emitted = true;
                    let _ = self
                        .runtime
                        .storage
                        .update_thread_status(&self.tid, ThreadStatus::Streaming);
                    self.runtime
                        .emit_tui(EngineStreamEvent::ThreadStatusChanged {
                            thread_id: self.thread_id.clone(),
                            status: "streaming".to_string(),
                        });
                }
                accumulated_text.push_str(&text);
            }
            TurnPhase::Unsolicited {
                accumulated_text,
                streaming_emitted,
                quiet_deadline,
                ..
            } => {
                if !*streaming_emitted {
                    *streaming_emitted = true;
                    let _ = self
                        .runtime
                        .storage
                        .update_thread_status(&self.tid, ThreadStatus::Streaming);
                    self.runtime
                        .emit_tui(EngineStreamEvent::ThreadStatusChanged {
                            thread_id: self.thread_id.clone(),
                            status: "streaming".to_string(),
                        });
                }
                let timeout = self.runtime.quiet_timeout();
                *quiet_deadline = Some(tokio::time::Instant::now() + timeout);
                accumulated_text.push_str(&text);
            }
            TurnPhase::Idle { .. } => {}
        }
        self.runtime.emit_tui(EngineStreamEvent::StreamChunk {
            thread_id: self.thread_id.clone(),
            content: text,
        });
    }
}

pub(super) fn is_thread_in_isolated_worktree(runtime: &EngineRuntime, tid: ThreadId) -> bool {
    let Ok(Some(thread)) = runtime.storage.get_thread(&tid) else {
        return false;
    };
    let Some(raw) = thread
        .cwd
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return false;
    };
    let path = Path::new(raw);
    if let Some(status) = runtime.git_inspector.inspect_git_status(path) {
        if status.is_worktree {
            return true;
        }
    }
    super::pty_notifier::is_isolated_worktree_path_with_bases(
        path,
        &runtime.effective_worktrees_base(),
        &runtime.effective_shadow_base(),
    )
}

fn normalize_acp_mode(mode: &str) -> String {
    mode.trim().to_ascii_lowercase().replace(['-', '_'], "")
}

pub(super) fn should_auto_allow_for_acp_mode(
    mode: Option<&str>,
    request: &ToolInvocationRequest,
) -> bool {
    let Some(raw) = mode else {
        return false;
    };
    match normalize_acp_mode(raw).as_str() {
        "auto" | "bypasspermissions" | "dontask" | "yolo" => true,
        "acceptedits" => request.is_write_or_edit_tool(),
        _ => false,
    }
}

pub(super) fn extract_billed_tokens(usage: Option<AcpUsage>) -> Option<u64> {
    let u = usage?;
    let total = if u.total_tokens > 0 {
        u.total_tokens
    } else {
        u.input_tokens
            .saturating_add(u.output_tokens)
            .saturating_add(u.cached_read_tokens)
            .saturating_add(u.cached_write_tokens)
            .saturating_add(u.thought_tokens)
    };
    (total > 0).then_some(total)
}

pub(super) fn is_cancel_stop_reason(reason: &str) -> bool {
    matches!(
        reason.trim().to_ascii_lowercase().as_str(),
        "cancelled" | "canceled" | "interrupted" | "user_cancelled" | "abort" | "aborted"
    )
}

pub(super) fn drain_local_command_outputs(buf: &mut String, chunk: &str) -> Option<String> {
    const TAGS: [(&str, &str); 2] = [
        ("<local-command-stdout>", "</local-command-stdout>"),
        ("<local-command-stderr>", "</local-command-stderr>"),
    ];
    buf.push_str(chunk);
    let mut parts = Vec::new();
    loop {
        let next = TAGS
            .iter()
            .filter_map(|(open, close)| {
                let s = buf.find(open)?;
                let after = s + open.len();
                let e = buf[after..].find(close)? + after;
                Some((s, after, e, close.len()))
            })
            .min_by_key(|(s, _, _, _)| *s);
        let Some((start, content_start, end, close_len)) = next else {
            break;
        };
        let inner = buf[content_start..end].trim();
        if !inner.is_empty() {
            parts.push(inner.to_string());
        }
        buf.drain(..end + close_len);
        let _ = start;
    }

    let has_open_tag = TAGS.iter().any(|(open, _)| buf.contains(open));
    if !has_open_tag {
        if let Some(last_lt) = buf.rfind('<') {
            let tail = &buf[last_lt..];
            if TAGS.iter().any(|(open, _)| open.starts_with(tail)) {
                buf.drain(..last_lt);
            } else {
                buf.clear();
            }
        } else {
            buf.clear();
        }
    }

    (!parts.is_empty()).then(|| format!("{}\n", parts.join("\n")))
}
