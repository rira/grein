use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use grein_acp::{
    AcpUsage, AgentDriver, DriverEvent, PolicyDecision, SessionId as AcpSessionId,
    ThreadId as AcpThreadId, ToolInvocationRequest,
};
use grein_core::model::{NodeId, ThreadId, ThreadStatus};
use grein_core::port::dto::{
    AgentConfigOption, AgentSlashCommand, ContextUsage, EngineStreamEvent, PermissionOption,
    PlanEntry, PlanEntryStatus,
};
use tokio::sync::{mpsc, oneshot};

use crate::subagent_watch::SubagentObserverPort;

use super::super::types::{
    acp_config_option_to_core, extract_model_mode_effort_from_options,
    format_permission_description, is_mode_option, is_model_option, merge_updated_config_options,
    select_permission_option, EngineError,
};
use super::listener_tools::{
    sync_session_plan_entries, ListenerToolContext, ListenerToolTracker, ToolCallInput,
    ToolCallUpdateInput,
};
use super::{EngineRuntime, PendingPermissionRecord, SessionListenerCmd};

pub(super) fn is_thread_in_isolated_worktree(runtime: &EngineRuntime, tid: ThreadId) -> bool {
    let Ok(Some(thread)) = runtime.storage.get_thread(&tid) else {
        return false;
    };
    let Some(raw) = thread.cwd.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    let path = Path::new(raw);
    if let Some(status) = runtime.git_inspector.inspect_git_status(path) {
        if status.is_worktree {
            return true;
        }
    }
    super::pty::is_isolated_worktree_path(path)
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

fn extract_billed_tokens(usage: Option<AcpUsage>) -> Option<u64> {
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

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(super) fn spawn_session_listener(
    runtime: Arc<EngineRuntime>,
    tid: ThreadId,
    thread_id: String,
    session_id: String,
    driver: Arc<dyn AgentDriver>,
    initial_leaf_id: NodeId,
    events: mpsc::UnboundedReceiver<DriverEvent>,
    cmd_rx: mpsc::UnboundedReceiver<SessionListenerCmd>,
) -> tokio::task::JoinHandle<()> {
    let observer = Arc::clone(&runtime.subagent_observer);
    spawn_session_listener_with_observer(
        runtime,
        observer,
        tid,
        thread_id,
        session_id,
        driver,
        initial_leaf_id,
        events,
        cmd_rx,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn spawn_session_listener_with_observer(
    runtime: Arc<EngineRuntime>,
    subagent_observer: Arc<dyn SubagentObserverPort>,
    tid: ThreadId,
    thread_id: String,
    session_id: String,
    driver: Arc<dyn AgentDriver>,
    initial_leaf_id: NodeId,
    mut events: mpsc::UnboundedReceiver<DriverEvent>,
    mut cmd_rx: mpsc::UnboundedReceiver<SessionListenerCmd>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut solicited_in_flight = false;
        let mut solicited_error_emitted = false;
        let mut solicited_turn_seq: u64 = 0;
        let mut wakeup_seq: u64 = 0;
        let mut wakeup_active = false;
        let mut solicited_done_tx: Option<oneshot::Sender<Result<NodeId, EngineError>>> = None;
        let mut accumulated_text = String::new();
        let mut current_leaf_id = initial_leaf_id;
        let mut unsolicited_streaming_emitted = false;
        let mut quiet_deadline: Option<tokio::time::Instant> = None;
        let (mut tool_tracker, _shutdown_guard) = ListenerToolTracker::new();

        let finalize_unsolicited = |runtime: &Arc<EngineRuntime>,
                                    current_leaf_id: &mut NodeId,
                                    accumulated_text: &mut String,
                                    unsolicited_streaming_emitted: &mut bool,
                                    quiet_deadline: &mut Option<tokio::time::Instant>,
                                    wakeup_active: &mut bool,
                                    tool_tracker: &mut ListenerToolTracker,
                                    solicited_turn_seq: u64,
                                    wakeup_seq: u64| {
            if !accumulated_text.trim().is_empty() {
                let text = std::mem::take(accumulated_text);
                if let Ok(new_leaf) = runtime.persist_assistant_node(tid, *current_leaf_id, text) {
                    *current_leaf_id = new_leaf;
                }
            } else {
                accumulated_text.clear();
            }
            let _ = runtime.storage.update_thread_status(&tid, ThreadStatus::Idle);
            runtime.emit_tui(EngineStreamEvent::TurnCompleted {
                thread_id: thread_id.clone(),
                billed_tokens: None,
            });
            runtime.emit_tui(EngineStreamEvent::ThreadStatusChanged {
                thread_id: thread_id.clone(),
                status: "idle".to_string(),
            });
            *unsolicited_streaming_emitted = false;
            *quiet_deadline = None;
            *wakeup_active = false;
            tool_tracker.finalize_eligible_subagents(
                runtime,
                subagent_observer.as_ref(),
                &thread_id,
                solicited_turn_seq,
                wakeup_seq,
                true,
            );
        };

        loop {
            let sleep_fut = async {
                match quiet_deadline {
                    Some(dl) => tokio::time::sleep_until(dl).await,
                    None => std::future::pending::<()>().await,
                }
            };

            tokio::select! {
                cmd_opt = cmd_rx.recv() => {
                    let Some(cmd) = cmd_opt else {
                        break;
                    };
                    match cmd {
                        SessionListenerCmd::PrepareSolicited { reply_tx } => {
                            if !solicited_in_flight
                                && (!accumulated_text.trim().is_empty()
                                    || unsolicited_streaming_emitted)
                            {
                                finalize_unsolicited(
                                    &runtime,
                                    &mut current_leaf_id,
                                    &mut accumulated_text,
                                    &mut unsolicited_streaming_emitted,
                                    &mut quiet_deadline,
                                    &mut wakeup_active,
                                    &mut tool_tracker,
                                    solicited_turn_seq,
                                    wakeup_seq,
                                );
                            } else {
                                quiet_deadline = None;
                                wakeup_active = false;
                            }
                            if let Ok(Some(t)) = runtime.storage.get_thread(&tid) {
                                current_leaf_id = t.active_leaf_id;
                            }
                            let _ = reply_tx.send(current_leaf_id);
                        }
                        SessionListenerCmd::StartSolicited { user_node_id, done_tx, ack_tx } => {
                            solicited_in_flight = true;
                            solicited_error_emitted = false;
                            solicited_turn_seq += 1;
                            current_leaf_id = user_node_id;
                            accumulated_text.clear();
                            unsolicited_streaming_emitted = false;
                            quiet_deadline = None;
                            wakeup_active = false;
                            tool_tracker.on_start_solicited();
                            solicited_done_tx = Some(done_tx);
                            let _ = ack_tx.send(());
                        }
                        SessionListenerCmd::AbortSolicited { ack_tx } => {
                            solicited_in_flight = false;
                            solicited_done_tx = None;
                            accumulated_text.clear();
                            unsolicited_streaming_emitted = false;
                            quiet_deadline = None;
                            wakeup_active = false;
                            let already_emitted = solicited_error_emitted;
                            solicited_error_emitted = false;
                            let _ = ack_tx.send(already_emitted);
                        }
                    }
                }
                ev_opt = events.recv() => {
                    let Some(ev) = ev_opt else {
                        if let Ok(mut state) = runtime.lock() {
                            EngineRuntime::prune_pending_permissions_locked(
                                &mut state,
                                None,
                                Some(&session_id),
                            );
                        }
                        if solicited_in_flight {
                            let msg = "ACP stream closed before PromptCompleted".to_string();
                            runtime.mark_thread_error(tid, &thread_id, &msg);
                            if let Some(tx) = solicited_done_tx.take() {
                                let _ = tx.send(Err(EngineError::Transport(msg)));
                            }
                        } else if !accumulated_text.trim().is_empty()
                            || unsolicited_streaming_emitted
                        {
                            finalize_unsolicited(
                                &runtime,
                                &mut current_leaf_id,
                                &mut accumulated_text,
                                &mut unsolicited_streaming_emitted,
                                &mut quiet_deadline,
                                &mut wakeup_active,
                                &mut tool_tracker,
                                solicited_turn_seq,
                                wakeup_seq,
                            );
                        }
                        break;
                    };

                    match ev {
                        DriverEvent::UserMessageChunk { .. } => {}
                        DriverEvent::StreamChunk { text, .. } => {
                            if !solicited_in_flight {
                                if !wakeup_active {
                                    wakeup_active = true;
                                    wakeup_seq += 1;
                                }
                                if !unsolicited_streaming_emitted {
                                    unsolicited_streaming_emitted = true;
                                    let _ = runtime.storage.update_thread_status(&tid, ThreadStatus::Streaming);
                                    runtime.emit_tui(EngineStreamEvent::ThreadStatusChanged {
                                        thread_id: thread_id.clone(),
                                        status: "streaming".to_string(),
                                    });
                                }
                                quiet_deadline = Some(tokio::time::Instant::now() + runtime.quiet_timeout());
                            }
                            accumulated_text.push_str(&text);
                            runtime.emit_tui(EngineStreamEvent::StreamChunk {
                                thread_id: thread_id.clone(),
                                content: text,
                            });
                        }
                        DriverEvent::ThoughtChunk { text, .. } => {
                            if !solicited_in_flight {
                                if !wakeup_active {
                                    wakeup_active = true;
                                    wakeup_seq += 1;
                                }
                                if quiet_deadline.is_some() {
                                    quiet_deadline = Some(tokio::time::Instant::now() + runtime.quiet_timeout());
                                }
                            }
                            runtime.emit_tui(EngineStreamEvent::ThoughtChunk {
                                thread_id: thread_id.clone(),
                                content: text,
                            });
                        }
                        DriverEvent::ToolCall {
                            tool_call_id,
                            name,
                            title,
                            args,
                            claude_tool_name,
                            raw_input,
                            parent_tool_use_id,
                            ..
                        } => {
                            if !solicited_in_flight {
                                if !wakeup_active {
                                    wakeup_active = true;
                                    wakeup_seq += 1;
                                }
                                if quiet_deadline.is_some() {
                                    quiet_deadline = Some(tokio::time::Instant::now() + runtime.quiet_timeout());
                                }
                            }
                            let ctx = ListenerToolContext {
                                runtime: &runtime,
                                observer: subagent_observer.as_ref(),
                                thread_id: &thread_id,
                                session_id: &session_id,
                                solicited_in_flight,
                                solicited_turn_seq,
                                wakeup_seq,
                            };
                            tool_tracker.handle_tool_call(
                                &ctx,
                                ToolCallInput {
                                    tool_call_id,
                                    name,
                                    title,
                                    args,
                                    claude_tool_name,
                                    raw_input,
                                    parent_tool_use_id,
                                },
                            );
                        }
                        DriverEvent::ToolCallUpdate {
                            tool_call_id,
                            name,
                            title,
                            status,
                            output,
                            claude_tool_name,
                            raw_input,
                            parent_tool_use_id,
                            ..
                        } => {
                            if !solicited_in_flight && quiet_deadline.is_some() {
                                quiet_deadline = Some(tokio::time::Instant::now() + runtime.quiet_timeout());
                            }
                            let ctx = ListenerToolContext {
                                runtime: &runtime,
                                observer: subagent_observer.as_ref(),
                                thread_id: &thread_id,
                                session_id: &session_id,
                                solicited_in_flight,
                                solicited_turn_seq,
                                wakeup_seq,
                            };
                            tool_tracker.handle_tool_call_update(
                                &ctx,
                                ToolCallUpdateInput {
                                    tool_call_id,
                                    name,
                                    title,
                                    status,
                                    output,
                                    claude_tool_name,
                                    raw_input,
                                    parent_tool_use_id,
                                },
                            );
                        }
                        DriverEvent::SessionInfoUpdate { title, .. } => {
                            let trimmed = title.trim();
                            if !trimmed.is_empty()
                                && runtime.storage.update_thread_title(&tid, trimmed).is_ok()
                            {
                                runtime.emit_tui(EngineStreamEvent::ThreadTitleUpdated {
                                    thread_id: thread_id.clone(),
                                    title: trimmed.to_string(),
                                });
                            }
                        }
                        DriverEvent::UsageUpdate {
                            used,
                            size,
                            parent_tool_use_id,
                            ..
                        } => {
                            if parent_tool_use_id.is_some() {
                                continue;
                            }
                            if !solicited_in_flight && !accumulated_text.trim().is_empty() {
                                finalize_unsolicited(
                                    &runtime,
                                    &mut current_leaf_id,
                                    &mut accumulated_text,
                                    &mut unsolicited_streaming_emitted,
                                    &mut quiet_deadline,
                                    &mut wakeup_active,
                                    &mut tool_tracker,
                                    solicited_turn_seq,
                                    wakeup_seq,
                                );
                            }
                            let resolved_usage = if let Ok(mut state) = runtime.lock() {
                                match state.active_acp_sessions.get_mut(&thread_id) {
                                    Some(entry) if entry.session_id == session_id => {
                                        let window = if size > 0 {
                                            size
                                        } else {
                                            entry.context_usage.map_or(0, |prev| prev.window_tokens)
                                        };
                                        let next = ContextUsage::new(used, window);
                                        entry.context_usage = Some(next);
                                        Some(next)
                                    }
                                    Some(_) => None,
                                    None => Some(ContextUsage::new(used, size)),
                                }
                            } else {
                                None
                            };
                            if let Some(usage) = resolved_usage {
                                runtime.emit_tui(EngineStreamEvent::ContextUsageUpdated {
                                    thread_id: thread_id.clone(),
                                    usage,
                                });
                            }
                        }
                        DriverEvent::PermissionRequested {
                            request_id,
                            tool_name,
                            title,
                            args,
                            kind,
                            claude_tool_name,
                            options,
                            ..
                        } => {
                            if !solicited_in_flight {
                                quiet_deadline = None;
                            }
                            let isolated = {
                                let rt_for_wt = Arc::clone(&runtime);
                                tokio::task::spawn_blocking(move || {
                                    is_thread_in_isolated_worktree(&rt_for_wt, tid)
                                })
                                .await
                                .unwrap_or(false)
                            };
                            let mut tool_request =
                                ToolInvocationRequest::new(&tool_name, args.clone())
                                    .with_isolated_worktree(isolated)
                                    .with_title(&title);
                            if let Some(ref k) = kind {
                                tool_request = tool_request.with_kind(k);
                            }
                            if let Some(ref cn) = claude_tool_name {
                                tool_request = tool_request.with_claude_tool_name(cn);
                            }
                            let policy_gate = runtime.resolve_policy_port_for_thread(tid);
                            let decision = if let Some(policy) = policy_gate.as_ref() {
                                policy.evaluate_scoped(
                                    &AcpSessionId::new(&session_id),
                                    &AcpThreadId::new(&thread_id),
                                    &tool_request,
                                )
                            } else {
                                PolicyDecision::PromptUser
                            };
                            match decision {
                                PolicyDecision::Allow => {
                                    let option_id = select_permission_option(&options, true);
                                    let _ = driver
                                        .respond_permission(request_id, Some(&option_id))
                                        .await;
                                    continue;
                                }
                                PolicyDecision::Deny => {
                                    let option_id = select_permission_option(&options, false);
                                    let _ = driver
                                        .respond_permission(request_id, Some(&option_id))
                                        .await;
                                    continue;
                                }
                                PolicyDecision::PromptUser => {
                                    let session_mode = runtime.lock().ok().and_then(|state| {
                                        state
                                            .active_acp_sessions
                                            .get(&thread_id)
                                            .filter(|e| e.session_id == session_id)
                                            .and_then(|e| e.mode.clone())
                                    });
                                    if should_auto_allow_for_acp_mode(
                                        session_mode.as_deref(),
                                        &tool_request,
                                    ) {
                                        let option_id = select_permission_option(&options, true);
                                        let _ = driver
                                            .respond_permission(request_id, Some(&option_id))
                                            .await;
                                        continue;
                                    }
                                }
                            }
                            let seq = runtime.next_perm_seq.fetch_add(1, Ordering::Relaxed);
                            let request_key = format!("{session_id}:{seq}");
                            let display_tool_name = claude_tool_name
                                .as_deref()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .or_else(|| {
                                    let trimmed = tool_name.trim();
                                    (!trimmed.is_empty()).then_some(trimmed)
                                })
                                .or_else(|| {
                                    let trimmed = title.trim();
                                    (!trimmed.is_empty()).then_some(trimmed)
                                })
                                .map(str::to_string);
                            let description = format_permission_description(
                                display_tool_name.as_deref().unwrap_or(&tool_name),
                                &title,
                                &args,
                            );
                            let mapped_options: Vec<PermissionOption> = options
                                .iter()
                                .map(|o| PermissionOption {
                                    option_id: o.option_id.clone(),
                                    name: o.name.clone(),
                                    kind: o.kind.clone(),
                                })
                                .collect();
                            if let Ok(mut state) = runtime.lock() {
                                state.pending_permissions.insert(
                                    request_key.clone(),
                                    PendingPermissionRecord {
                                        driver: Arc::clone(&driver),
                                        json_rpc_id: request_id,
                                        options,
                                        session_id: session_id.clone(),
                                        thread_id: thread_id.clone(),
                                        request: tool_request,
                                        policy_gate,
                                    },
                                );
                            }
                            let _ = runtime
                                .storage
                                .update_thread_status(&tid, ThreadStatus::PermissionRequired);
                            runtime.emit_tui(EngineStreamEvent::ThreadStatusChanged {
                                thread_id: thread_id.clone(),
                                status: "permission_required".to_string(),
                            });
                            runtime.emit_tui(EngineStreamEvent::PermissionRequested {
                                request_id: request_key,
                                description,
                                thread_id: Some(thread_id.clone()),
                                tool_name: display_tool_name,
                                options: mapped_options,
                            });
                        }
                        DriverEvent::PromptCompleted { usage, .. } => {
                            if !accumulated_text.is_empty() {
                                let text = std::mem::take(&mut accumulated_text);
                                match runtime.persist_assistant_node(tid, current_leaf_id, text) {
                                    Ok(new_leaf) => current_leaf_id = new_leaf,
                                    Err(err) => {
                                        let msg = err.to_string();
                                        runtime.mark_thread_error(tid, &thread_id, &msg);
                                        solicited_in_flight = false;
                                        solicited_error_emitted = true;
                                        if let Some(tx) = solicited_done_tx.take() {
                                            let _ = tx.send(Err(err));
                                        }
                                        continue;
                                    }
                                }
                            }
                            let billed_tokens = extract_billed_tokens(usage);
                            let _ = runtime.storage.update_thread_status(&tid, ThreadStatus::Idle);
                            runtime.emit_tui(EngineStreamEvent::TurnCompleted {
                                thread_id: thread_id.clone(),
                                billed_tokens,
                            });
                            runtime.emit_tui(EngineStreamEvent::ThreadStatusChanged {
                                thread_id: thread_id.clone(),
                                status: "idle".to_string(),
                            });
                            runtime.spawn_background_metadata_refresh();
                            solicited_in_flight = false;
                            solicited_error_emitted = false;
                            unsolicited_streaming_emitted = false;
                            quiet_deadline = None;
                            wakeup_active = false;
                            tool_tracker.finalize_eligible_subagents(
                                &runtime,
                                subagent_observer.as_ref(),
                                &thread_id,
                                solicited_turn_seq,
                                wakeup_seq,
                                false,
                            );
                            if let Some(tx) = solicited_done_tx.take() {
                                let _ = tx.send(Ok(current_leaf_id));
                            }
                        }
                        DriverEvent::Error { message, .. } => {
                            runtime.mark_thread_error(tid, &thread_id, &message);
                            accumulated_text.clear();
                            unsolicited_streaming_emitted = false;
                            quiet_deadline = None;
                            wakeup_active = false;
                            if solicited_in_flight {
                                solicited_in_flight = false;
                                solicited_error_emitted = true;
                                if let Some(tx) = solicited_done_tx.take() {
                                    let _ = tx.send(Err(EngineError::Transport(message)));
                                }
                            }
                        }
                        DriverEvent::CurrentModeUpdate {
                            current_mode_id, ..
                        } => {
                            let mut updated_meta = None;
                            let mut updated_opts = None;
                            if let Ok(mut state) = runtime.lock() {
                                if let Some(entry) = state.active_acp_sessions.get_mut(&thread_id) {
                                    if entry.session_id == session_id
                                        && !current_mode_id.trim().is_empty()
                                    {
                                        let mut changed_opt = false;
                                        for opt in &mut entry.config_options {
                                            if is_mode_option(opt)
                                                && opt.current_value != current_mode_id
                                            {
                                                opt.current_value = current_mode_id.clone();
                                                changed_opt = true;
                                            }
                                        }
                                        let (model, mode, effort) =
                                            extract_model_mode_effort_from_options(
                                                &entry.config_options,
                                                entry.model.clone(),
                                                Some(current_mode_id),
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
                                runtime.emit_tui(EngineStreamEvent::AgentMetaUpdated {
                                    thread_id: thread_id.clone(),
                                    model,
                                    mode,
                                    effort,
                                });
                            }
                            if let Some(config_options) = updated_opts {
                                runtime.emit_tui(EngineStreamEvent::AgentConfigUpdated {
                                    thread_id: thread_id.to_string(),
                                    config_options,
                                });
                            }
                        }
                        DriverEvent::CurrentModelUpdate { model_id, .. } => {
                            let mut updated_meta = None;
                            let mut updated_opts = None;
                            if let Ok(mut state) = runtime.lock() {
                                if let Some(entry) = state.active_acp_sessions.get_mut(&thread_id) {
                                    if entry.session_id == session_id
                                        && !model_id.trim().is_empty()
                                    {
                                        let mut changed_opt = false;
                                        for opt in &mut entry.config_options {
                                            if is_model_option(opt)
                                                && opt.current_value != model_id
                                            {
                                                opt.current_value = model_id.clone();
                                                changed_opt = true;
                                            }
                                        }
                                        let (model, mode, effort) =
                                            extract_model_mode_effort_from_options(
                                                &entry.config_options,
                                                Some(model_id),
                                                entry.mode.clone(),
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
                                runtime.emit_tui(EngineStreamEvent::AgentMetaUpdated {
                                    thread_id: thread_id.clone(),
                                    model,
                                    mode,
                                    effort,
                                });
                            }
                            if let Some(config_options) = updated_opts {
                                runtime.emit_tui(EngineStreamEvent::AgentConfigUpdated {
                                    thread_id: thread_id.to_string(),
                                    config_options,
                                });
                            }
                        }
                        DriverEvent::ConfigOptionUpdate { config_options, .. } => {
                            let incoming: Vec<AgentConfigOption> = config_options
                                .iter()
                                .map(acp_config_option_to_core)
                                .collect();
                            let mut emit_opts = None;
                            let mut emit_meta = None;
                            if let Ok(mut state) = runtime.lock() {
                                if let Some(entry) = state.active_acp_sessions.get_mut(&thread_id) {
                                    if entry.session_id == session_id {
                                        let (merged, next_legacy_model, next_legacy_mode) =
                                            merge_updated_config_options(
                                                &entry.config_options,
                                                incoming,
                                                entry.has_legacy_model,
                                                entry.has_legacy_mode,
                                            );
                                        entry.has_legacy_model = next_legacy_model;
                                        entry.has_legacy_mode = next_legacy_mode;
                                        let (new_model, new_mode, new_effort) =
                                            extract_model_mode_effort_from_options(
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
                                runtime.emit_tui(EngineStreamEvent::AgentConfigUpdated {
                                    thread_id: thread_id.clone(),
                                    config_options,
                                });
                            }
                            if let Some((model, mode, effort)) = emit_meta {
                                runtime.emit_tui(EngineStreamEvent::AgentMetaUpdated {
                                    thread_id: thread_id.clone(),
                                    model,
                                    mode,
                                    effort,
                                });
                            }
                        }
                        DriverEvent::AvailableCommandsUpdate { commands, .. } => {
                            let converted: Vec<AgentSlashCommand> = commands
                                .into_iter()
                                .map(|c| AgentSlashCommand {
                                    name: c.name,
                                    description: c.description,
                                })
                                .collect();
                            let mut updated = false;
                            if let Ok(mut state) = runtime.lock() {
                                if let Some(entry) = state.active_acp_sessions.get_mut(&thread_id) {
                                    if entry.session_id == session_id {
                                        entry.available_commands = converted.clone();
                                        updated = true;
                                    }
                                }
                            }
                            if updated {
                                runtime.emit_tui(EngineStreamEvent::AgentCommandsUpdated {
                                    thread_id: thread_id.clone(),
                                    commands: converted,
                                });
                            }
                        }
                        DriverEvent::PlanUpdate { entries, .. } => {
                            if !solicited_in_flight && quiet_deadline.is_some() {
                                quiet_deadline = Some(tokio::time::Instant::now() + runtime.quiet_timeout());
                            }
                            let converted: Vec<PlanEntry> = entries
                                .into_iter()
                                .map(|entry| PlanEntry {
                                    content: entry.content,
                                    status: PlanEntryStatus::parse_lossy(&entry.status),
                                    priority: entry.priority,
                                })
                                .collect();
                            sync_session_plan_entries(&runtime, &thread_id, &session_id, converted);
                        }
                    }
                }
                _ = sleep_fut, if quiet_deadline.is_some() => {
                    if !solicited_in_flight
                        && (!accumulated_text.trim().is_empty() || unsolicited_streaming_emitted)
                    {
                        finalize_unsolicited(
                            &runtime,
                            &mut current_leaf_id,
                            &mut accumulated_text,
                            &mut unsolicited_streaming_emitted,
                            &mut quiet_deadline,
                            &mut wakeup_active,
                            &mut tool_tracker,
                            solicited_turn_seq,
                            wakeup_seq,
                        );
                    } else {
                        quiet_deadline = None;
                        wakeup_active = false;
                    }
                }
            }
        }
    })
}
