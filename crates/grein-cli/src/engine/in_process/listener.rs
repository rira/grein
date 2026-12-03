use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use grein_acp::{
    AgentDriver, DriverEvent, PolicyDecision, SessionId as AcpSessionId,
    ThreadId as AcpThreadId, ToolInvocationRequest,
};
use grein_core::model::{NodeId, ThreadId, ThreadStatus};
use grein_core::port::dto::{
    AgentConfigOption, AgentSlashCommand, EngineStreamEvent, PlanEntry, PlanEntryStatus,
    SubagentSnapshot, SubagentStatus,
};
use tokio::sync::{mpsc, oneshot};

use crate::subagent_watch::SubagentObserverPort;

use super::super::types::{
    acp_config_option_to_core, extract_model_and_mode_from_options, extract_subagent_role,
    extract_subagent_type, extract_tool_call_summary, format_permission_description,
    merge_updated_config_options, now_epoch_ms, select_permission_option, EngineError,
};
use super::{EngineRuntime, PendingPermissionRecord, SessionListenerCmd, TrackedLayer1Subagent};

fn finalize_eligible_subagents(
    observer: &dyn SubagentObserverPort,
    thread_id: &str,
    active_subagents: &mut HashMap<String, TrackedLayer1Subagent>,
    current_turn_seq: u64,
    current_wakeup_seq: u64,
    is_unsolicited: bool,
) {
    let eligible_ids: Vec<String> = active_subagents
        .iter()
        .filter(|(_, sa)| {
            if is_unsolicited {
                !(sa.launched_unsolicited && sa.launched_wakeup_seq == current_wakeup_seq)
            } else {
                sa.launched_unsolicited || sa.launched_turn_seq < current_turn_seq
            }
        })
        .map(|(id, _)| id.clone())
        .collect();

    for id in eligible_ids {
        if !observer.is_confirmed_running(thread_id, &id) {
            observer.mark_terminal(
                thread_id,
                &id,
                SubagentStatus::Completed,
                Some("done".to_string()),
            );
            active_subagents.remove(&id);
        }
    }
}

fn is_thread_in_isolated_worktree(runtime: &EngineRuntime, tid: ThreadId) -> bool {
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
        let mut active_tool_names: HashMap<String, String> = HashMap::new();
        let mut active_subagents: HashMap<String, TrackedLayer1Subagent> = HashMap::new();

        let finalize_unsolicited = |runtime: &EngineRuntime,
                                    current_leaf_id: &mut NodeId,
                                    accumulated_text: &mut String,
                                    unsolicited_streaming_emitted: &mut bool,
                                    quiet_deadline: &mut Option<tokio::time::Instant>,
                                    wakeup_active: &mut bool,
                                    active_subagents: &mut HashMap<String, TrackedLayer1Subagent>,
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
            });
            runtime.emit_tui(EngineStreamEvent::ThreadStatusChanged {
                thread_id: thread_id.clone(),
                status: "idle".to_string(),
            });
            *unsolicited_streaming_emitted = false;
            *quiet_deadline = None;
            *wakeup_active = false;
            finalize_eligible_subagents(
                subagent_observer.as_ref(),
                &thread_id,
                active_subagents,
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
                            if !solicited_in_flight && !accumulated_text.trim().is_empty() {
                                finalize_unsolicited(
                                    &runtime,
                                    &mut current_leaf_id,
                                    &mut accumulated_text,
                                    &mut unsolicited_streaming_emitted,
                                    &mut quiet_deadline,
                                    &mut wakeup_active,
                                    &mut active_subagents,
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
                        if solicited_in_flight {
                            let msg = "ACP stream closed before PromptCompleted".to_string();
                            runtime.mark_thread_error(tid, &thread_id, &msg);
                            if let Some(tx) = solicited_done_tx.take() {
                                let _ = tx.send(Err(EngineError::Transport(msg)));
                            }
                        } else if !accumulated_text.trim().is_empty() {
                            finalize_unsolicited(
                                &runtime,
                                &mut current_leaf_id,
                                &mut accumulated_text,
                                &mut unsolicited_streaming_emitted,
                                &mut quiet_deadline,
                                &mut wakeup_active,
                                &mut active_subagents,
                                solicited_turn_seq,
                                wakeup_seq,
                            );
                        }
                        break;
                    };

                    match ev {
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
                        DriverEvent::ToolCall { tool_call_id, name, title, args, .. } => {
                            if !solicited_in_flight {
                                if !wakeup_active {
                                    wakeup_active = true;
                                    wakeup_seq += 1;
                                }
                                if quiet_deadline.is_some() {
                                    quiet_deadline = Some(tokio::time::Instant::now() + runtime.quiet_timeout());
                                }
                            }
                            let tool_name = if !name.is_empty() {
                                name.clone()
                            } else if !title.is_empty() {
                                title.clone()
                            } else {
                                "tool".to_string()
                            };
                            active_tool_names.insert(tool_call_id.clone(), tool_name.clone());
                            let summary = extract_tool_call_summary(&tool_name, &title, &args);
                            runtime.emit_tui(EngineStreamEvent::ToolInvoked {
                                thread_id: thread_id.clone(),
                                tool_name: tool_name.clone(),
                                tool_call_id: (!tool_call_id.is_empty())
                                    .then(|| tool_call_id.clone()),
                                summary,
                                started_at_ms: Some(now_epoch_ms()),
                            });
                            runtime.emit_tui(EngineStreamEvent::ToolActivityUpdated {
                                thread_id: thread_id.clone(),
                                tool_name: Some(tool_name.clone()),
                            });

                            if name == "invoke_subagent"
                                || name.contains("invoke_subagent")
                                || tool_name.contains("invoke_subagent")
                            {
                                let snap = SubagentSnapshot {
                                    id: tool_call_id.clone(),
                                    role: extract_subagent_role(&args, &title),
                                    agent_type: extract_subagent_type(&args),
                                    model: None,
                                    activity: Some("running".to_string()),
                                    status: SubagentStatus::Running,
                                    started_at_ms: now_epoch_ms(),
                                };
                                active_subagents.insert(
                                    tool_call_id.clone(),
                                    TrackedLayer1Subagent {
                                        snapshot: snap.clone(),
                                        launched_turn_seq: solicited_turn_seq,
                                        launched_unsolicited: !solicited_in_flight,
                                        launched_wakeup_seq: wakeup_seq,
                                    },
                                );
                                runtime.emit_tui(EngineStreamEvent::SubagentUpdated {
                                    thread_id: thread_id.clone(),
                                    subagent: snap.clone(),
                                });
                                subagent_observer.register_subagent(&thread_id, snap);
                            }
                        }
                        DriverEvent::ToolCallUpdate {
                            tool_call_id,
                            name,
                            title,
                            status,
                            output,
                            ..
                        } => {
                            if !solicited_in_flight && quiet_deadline.is_some() {
                                quiet_deadline = Some(tokio::time::Instant::now() + runtime.quiet_timeout());
                            }
                            let is_done = status.eq_ignore_ascii_case("completed")
                                || status.eq_ignore_ascii_case("done");
                            let is_failed = status.eq_ignore_ascii_case("failed")
                                || status.eq_ignore_ascii_case("error");

                            if is_done || is_failed {
                                let resolved_name = if !name.is_empty() {
                                    active_tool_names.remove(&tool_call_id);
                                    name
                                } else {
                                    active_tool_names
                                        .remove(&tool_call_id)
                                        .unwrap_or_else(|| "tool".to_string())
                                };
                                let resolved_output = if output.is_empty() && !is_done {
                                    status.clone()
                                } else {
                                    output.clone()
                                };
                                runtime.emit_tui(EngineStreamEvent::ToolResult {
                                    thread_id: thread_id.clone(),
                                    tool_name: resolved_name,
                                    output: resolved_output.clone(),
                                    tool_call_id: (!tool_call_id.is_empty())
                                        .then(|| tool_call_id.clone()),
                                    is_error: is_failed,
                                    completed_at_ms: Some(now_epoch_ms()),
                                });
                                runtime.emit_tui(EngineStreamEvent::ToolActivityUpdated {
                                    thread_id: thread_id.clone(),
                                    tool_name: active_tool_names.values().next().cloned(),
                                });

                                let watch = subagent_observer.as_ref();
                                if let Some(sa) = active_subagents.get_mut(&tool_call_id) {
                                    if is_failed {
                                        let reason = if resolved_output.trim().is_empty() {
                                            "failed".to_string()
                                        } else {
                                            resolved_output.trim().chars().take(60).collect()
                                        };
                                        watch.mark_terminal(
                                            &thread_id,
                                            &tool_call_id,
                                            SubagentStatus::Failed,
                                            Some(reason),
                                        );
                                        active_subagents.remove(&tool_call_id);
                                    } else {
                                        watch.ingest_tool_output(&thread_id, &tool_call_id, &output);
                                        sa.snapshot.activity = Some("background active".to_string());
                                        watch.update_activity_if_unlinked(
                                            &thread_id,
                                            &tool_call_id,
                                            "background active",
                                        );
                                    }
                                }
                            } else {
                                let resolved_name = if !name.is_empty() {
                                    if !tool_call_id.is_empty() {
                                        active_tool_names.insert(tool_call_id.clone(), name.clone());
                                    }
                                    name
                                } else if let Some(existing) = active_tool_names.get(&tool_call_id) {
                                    existing.clone()
                                } else {
                                    let fallback = title
                                        .as_deref()
                                        .map(str::trim)
                                        .filter(|s| !s.is_empty())
                                        .unwrap_or("tool")
                                        .to_string();
                                    if !tool_call_id.is_empty() {
                                        active_tool_names
                                            .insert(tool_call_id.clone(), fallback.clone());
                                    }
                                    fallback
                                };
                                runtime.emit_tui(EngineStreamEvent::ToolProgress {
                                    thread_id: thread_id.clone(),
                                    tool_call_id: (!tool_call_id.is_empty())
                                        .then(|| tool_call_id.clone()),
                                    tool_name: resolved_name,
                                    status: (!status.is_empty()).then_some(status),
                                    summary: title.filter(|t| !t.trim().is_empty()),
                                    output: (!output.is_empty()).then_some(output),
                                    updated_at_ms: Some(now_epoch_ms()),
                                });
                            }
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
                        DriverEvent::UsageUpdate { .. } => {
                            if !solicited_in_flight && !accumulated_text.trim().is_empty() {
                                finalize_unsolicited(
                                    &runtime,
                                    &mut current_leaf_id,
                                    &mut accumulated_text,
                                    &mut unsolicited_streaming_emitted,
                                    &mut quiet_deadline,
                                    &mut wakeup_active,
                                    &mut active_subagents,
                                    solicited_turn_seq,
                                    wakeup_seq,
                                );
                            }
                        }
                        DriverEvent::PermissionRequested {
                            request_id,
                            tool_name,
                            title,
                            args,
                            options,
                            ..
                        } => {
                            if !solicited_in_flight {
                                quiet_deadline = None;
                            }
                            let tool_request = ToolInvocationRequest::new(&tool_name, args.clone())
                                .with_isolated_worktree(is_thread_in_isolated_worktree(&runtime, tid));
                            if let Some(policy) = runtime.policy.as_ref() {
                                match policy.evaluate_scoped(
                                    &AcpSessionId::new(&session_id),
                                    &AcpThreadId::new(&thread_id),
                                    &tool_request,
                                ) {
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
                                    PolicyDecision::PromptUser => {}
                                }
                            }
                            let seq = runtime.next_perm_seq.fetch_add(1, Ordering::Relaxed);
                            let request_key = format!("{session_id}:{seq}");
                            let description = format_permission_description(&tool_name, &title, &args);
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
                            });
                        }
                        DriverEvent::PromptCompleted { .. } => {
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
                            let _ = runtime.storage.update_thread_status(&tid, ThreadStatus::Idle);
                            runtime.emit_tui(EngineStreamEvent::TurnCompleted {
                                thread_id: thread_id.clone(),
                            });
                            runtime.emit_tui(EngineStreamEvent::ThreadStatusChanged {
                                thread_id: thread_id.clone(),
                                status: "idle".to_string(),
                            });
                            solicited_in_flight = false;
                            solicited_error_emitted = false;
                            unsolicited_streaming_emitted = false;
                            quiet_deadline = None;
                            wakeup_active = false;
                            finalize_eligible_subagents(
                                subagent_observer.as_ref(),
                                &thread_id,
                                &mut active_subagents,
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
                                        entry.mode = Some(current_mode_id.clone());
                                        let mut changed_opt = false;
                                        for opt in &mut entry.config_options {
                                            if (opt.id == "mode"
                                                || opt.category.as_deref() == Some("mode"))
                                                && opt.current_value != current_mode_id
                                            {
                                                opt.current_value = current_mode_id.clone();
                                                changed_opt = true;
                                            }
                                        }
                                        updated_meta = Some((entry.model.clone(), entry.mode.clone()));
                                        if changed_opt {
                                            updated_opts = Some(entry.config_options.clone());
                                        }
                                    }
                                }
                            }
                            if let Some((model, mode)) = updated_meta {
                                runtime.emit_tui(EngineStreamEvent::AgentMetaUpdated {
                                    thread_id: thread_id.clone(),
                                    model,
                                    mode,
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
                                        let (new_model, new_mode) =
                                            extract_model_and_mode_from_options(
                                                &merged,
                                                entry.model.clone(),
                                                entry.mode.clone(),
                                            );
                                        let meta_changed =
                                            new_model != entry.model || new_mode != entry.mode;
                                        entry.config_options = merged.clone();
                                        entry.model = new_model.clone();
                                        entry.mode = new_mode.clone();
                                        emit_opts = Some(merged);
                                        if meta_changed || new_model.is_some() || new_mode.is_some()
                                        {
                                            emit_meta = Some((new_model, new_mode));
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
                            if let Some((model, mode)) = emit_meta {
                                runtime.emit_tui(EngineStreamEvent::AgentMetaUpdated {
                                    thread_id: thread_id.clone(),
                                    model,
                                    mode,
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
                            let should_emit = if let Ok(mut state) = runtime.lock() {
                                match state.active_acp_sessions.get_mut(&thread_id) {
                                    Some(entry) if entry.session_id == session_id => {
                                        entry.plan_entries = converted.clone();
                                        true
                                    }
                                    Some(_) => false,
                                    None => true,
                                }
                            } else {
                                false
                            };
                            if should_emit {
                                runtime.emit_tui(EngineStreamEvent::PlanUpdated {
                                    thread_id: thread_id.clone(),
                                    entries: converted,
                                });
                            }
                        }
                    }
                }
                _ = sleep_fut, if quiet_deadline.is_some() => {
                    if !solicited_in_flight && !accumulated_text.trim().is_empty() {
                        finalize_unsolicited(
                            &runtime,
                            &mut current_leaf_id,
                            &mut accumulated_text,
                            &mut unsolicited_streaming_emitted,
                            &mut quiet_deadline,
                            &mut wakeup_active,
                            &mut active_subagents,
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

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::super::pty::is_isolated_worktree_path_with_bases;
    use super::super::InProcessEngine;
    use super::is_thread_in_isolated_worktree;
    use crate::engine::types::parse_typed_id;

    #[test]
    fn test_is_isolated_worktree_path_uses_xdg_bases_without_legacy_dot_grein() {
        let temp = tempfile::tempdir().expect("tempdir");
        let worktrees_base = temp.path().join("xdg-data/grein/worktrees");
        let shadow_base = temp.path().join("xdg-cache/grein/shadow");

        let xdg_wt = worktrees_base.join("repo-0123456789abcdef/feat");
        assert!(is_isolated_worktree_path_with_bases(
            &xdg_wt,
            &worktrees_base,
            &shadow_base,
        ));

        let xdg_shadow = shadow_base.join("ws-0123456789abcdef");
        assert!(is_isolated_worktree_path_with_bases(
            &xdg_shadow,
            &worktrees_base,
            &shadow_base,
        ));

        assert!(is_isolated_worktree_path_with_bases(
            Path::new("/custom/grein/worktrees/repo-0123456789abcdef/feat/src"),
            &worktrees_base,
            &shadow_base,
        ));

        assert!(!is_isolated_worktree_path_with_bases(
            Path::new("/tmp/plain-workspace"),
            &worktrees_base,
            &shadow_base,
        ));
        assert!(!is_isolated_worktree_path_with_bases(
            Path::new("/tmp/repo/.grein/worktrees/feat"),
            &worktrees_base,
            &shadow_base,
        ));
        assert!(!is_isolated_worktree_path_with_bases(
            Path::new("/tmp/repo/.grein/shadow/ws"),
            &worktrees_base,
            &shadow_base,
        ));
    }

    #[cfg(unix)]
    #[test]
    fn test_is_isolated_worktree_path_detects_canonical_cwd_behind_symlinked_xdg_bases() {
        let temp = tempfile::tempdir().expect("tempdir");
        let real_root = temp.path().join("real");
        let real_shadow_ws = real_root.join("cache/grein/shadow/ws-0123456789abcdef");
        let real_wt_ws = real_root.join("custom-data/worktrees/repo-0123456789abcdef/feat");
        std::fs::create_dir_all(&real_shadow_ws).expect("mkdir real shadow ws");
        std::fs::create_dir_all(&real_wt_ws).expect("mkdir real wt ws");

        let link_root = temp.path().join("link");
        std::os::unix::fs::symlink(&real_root, &link_root).expect("symlink root");

        let symlinked_worktrees_base = link_root.join("custom-data/worktrees");
        let symlinked_shadow_base = link_root.join("cache/grein/shadow");

        let canon_shadow_ws = std::fs::canonicalize(&real_shadow_ws).expect("canon shadow ws");
        assert!(
            is_isolated_worktree_path_with_bases(
                &canon_shadow_ws,
                &symlinked_worktrees_base,
                &symlinked_shadow_base,
            ),
            "canonicalized shadow cwd {} must match symlinked shadow base {}",
            canon_shadow_ws.display(),
            symlinked_shadow_base.display()
        );

        let canon_wt_ws = std::fs::canonicalize(&real_wt_ws).expect("canon wt ws");
        assert!(
            is_isolated_worktree_path_with_bases(
                &canon_wt_ws,
                &symlinked_worktrees_base,
                &symlinked_shadow_base,
            ),
            "canonicalized worktree cwd {} must match symlinked worktrees base {}",
            canon_wt_ws.display(),
            symlinked_worktrees_base.display()
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_is_thread_in_isolated_worktree_detects_symlinked_cache_shadow() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _xdg = crate::test_env::isolate_xdg(temp.path()).await;

        let real_cache = temp.path().join("real-cache");
        let real_shadow_ws = real_cache.join("shadow/ws-0123456789abcdef");
        std::fs::create_dir_all(&real_shadow_ws).expect("mkdir real shadow ws");

        let link_cache = temp.path().join("link-cache");
        std::os::unix::fs::symlink(&real_cache, &link_cache).expect("symlink cache");
        std::env::set_var("GREIN_CACHE_DIR", &link_cache);

        let canon_shadow_ws = std::fs::canonicalize(&real_shadow_ws).expect("canon shadow ws");
        let engine = InProcessEngine::in_memory().expect("in_memory");
        let scoped = engine
            .create_root_thread_in_cwd(
                Some("Shadow Thread"),
                Some(&canon_shadow_ws.to_string_lossy()),
            )
            .await
            .expect("create_root_thread_in_cwd");
        let tid = parse_typed_id(&scoped.thread_id).expect("tid");
        assert!(
            is_thread_in_isolated_worktree(&engine.runtime, tid),
            "thread in canonicalized shadow dir {} must be isolated behind symlinked GREIN_CACHE_DIR {}",
            canon_shadow_ws.display(),
            link_cache.display()
        );
    }
}
