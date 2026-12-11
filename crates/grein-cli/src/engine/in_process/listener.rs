use std::sync::atomic::Ordering;
use std::sync::Arc;

use grein_acp::{
    AgentDriver, DriverEvent, PolicyDecision, SessionId as AcpSessionId, ThreadId as AcpThreadId,
    ToolInvocationRequest,
};
use grein_core::model::{NodeId, ThreadId, ThreadStatus};
use grein_core::port::dto::{ContextUsage, EngineStreamEvent, PermissionOption, PlanEntry, PlanEntryStatus};
use tokio::sync::{mpsc, oneshot};

use crate::subagent_watch::SubagentObserverPort;

use super::super::types::{format_permission_description, select_permission_option, EngineError};
pub(super) use super::listener_meta::is_thread_in_isolated_worktree;
use super::listener_meta::{extract_billed_tokens, should_auto_allow_for_acp_mode};
use super::listener_tools::{
    sync_session_plan_entries, ListenerToolContext, ListenerToolTracker, ToolCallInput,
    ToolCallUpdateInput,
};
use super::{EngineRuntime, PendingPermissionRecord, SessionListenerCmd};

enum TurnPhase {
    Idle {
        last_solicited_error_emitted: bool,
    },
    Solicited {
        done_tx: Option<oneshot::Sender<Result<NodeId, EngineError>>>,
        accumulated_text: String,
    },
    Unsolicited {
        accumulated_text: String,
        streaming_emitted: bool,
        quiet_deadline: Option<tokio::time::Instant>,
        wakeup_active: bool,
    },
}

impl TurnPhase {
    fn idle() -> Self {
        Self::Idle {
            last_solicited_error_emitted: false,
        }
    }

    fn is_solicited(&self) -> bool {
        matches!(self, Self::Solicited { .. })
    }

    fn quiet_deadline(&self) -> Option<tokio::time::Instant> {
        match self {
            Self::Unsolicited { quiet_deadline, .. } => *quiet_deadline,
            _ => None,
        }
    }
}

pub(super) struct ListenerContext {
    pub(super) runtime: Arc<EngineRuntime>,
    subagent_observer: Arc<dyn SubagentObserverPort>,
    tid: ThreadId,
    pub(super) thread_id: String,
    pub(super) session_id: String,
    driver: Arc<dyn AgentDriver>,
    current_leaf_id: NodeId,
    solicited_turn_seq: u64,
    wakeup_seq: u64,
    phase: TurnPhase,
    tool_tracker: ListenerToolTracker,
}

impl ListenerContext {
    fn enter_unsolicited_if_idle(&mut self) {
        if matches!(self.phase, TurnPhase::Idle { .. }) {
            self.phase = TurnPhase::Unsolicited {
                accumulated_text: String::new(),
                streaming_emitted: false,
                quiet_deadline: None,
                wakeup_active: false,
            };
        }
    }

    fn refresh_unsolicited_quiet_if_armed(&mut self) {
        let timeout = self.runtime.quiet_timeout();
        if let TurnPhase::Unsolicited {
            quiet_deadline: Some(deadline),
            ..
        } = &mut self.phase
        {
            *deadline = tokio::time::Instant::now() + timeout;
        }
    }

    fn record_unsolicited_wakeup(&mut self) {
        self.enter_unsolicited_if_idle();
        if let TurnPhase::Unsolicited { wakeup_active, .. } = &mut self.phase {
            if !*wakeup_active {
                *wakeup_active = true;
                self.wakeup_seq += 1;
            }
        }
    }

    fn finalize_unsolicited_text(&mut self, accumulated_text: String) {
        if !accumulated_text.trim().is_empty() {
            if let Ok(new_leaf) = self.runtime.persist_assistant_node(
                self.tid,
                self.current_leaf_id,
                accumulated_text,
            ) {
                self.current_leaf_id = new_leaf;
            }
        }
        let _ = self
            .runtime
            .storage
            .update_thread_status(&self.tid, ThreadStatus::Idle);
        self.runtime.emit_tui(EngineStreamEvent::TurnCompleted {
            thread_id: self.thread_id.clone(),
            billed_tokens: None,
        });
        self.runtime.emit_tui(EngineStreamEvent::ThreadStatusChanged {
            thread_id: self.thread_id.clone(),
            status: "idle".to_string(),
        });
        self.tool_tracker.finalize_eligible_subagents(
            &self.runtime,
            self.subagent_observer.as_ref(),
            &self.thread_id,
            self.solicited_turn_seq,
            self.wakeup_seq,
            true,
        );
    }

    fn finalize_unsolicited(&mut self) {
        let prev = std::mem::replace(&mut self.phase, TurnPhase::idle());
        if let TurnPhase::Unsolicited {
            accumulated_text, ..
        } = prev
        {
            self.finalize_unsolicited_text(accumulated_text);
        }
    }

    fn handle_cmd(&mut self, cmd: SessionListenerCmd) {
        match cmd {
            SessionListenerCmd::PrepareSolicited { reply_tx } => {
                if let TurnPhase::Unsolicited {
                    accumulated_text,
                    streaming_emitted,
                    ..
                } = &self.phase
                {
                    if !accumulated_text.trim().is_empty() || *streaming_emitted {
                        self.finalize_unsolicited();
                    } else {
                        self.phase = TurnPhase::idle();
                    }
                }
                if let Ok(Some(t)) = self.runtime.storage.get_thread(&self.tid) {
                    self.current_leaf_id = t.active_leaf_id;
                }
                let _ = reply_tx.send(self.current_leaf_id);
            }
            SessionListenerCmd::StartSolicited {
                user_node_id,
                done_tx,
                ack_tx,
            } => {
                self.solicited_turn_seq += 1;
                self.current_leaf_id = user_node_id;
                self.tool_tracker.on_start_solicited();
                self.phase = TurnPhase::Solicited {
                    done_tx: Some(done_tx),
                    accumulated_text: String::new(),
                };
                let _ = ack_tx.send(());
            }
            SessionListenerCmd::AbortSolicited { ack_tx } => {
                let already_emitted = matches!(
                    self.phase,
                    TurnPhase::Idle {
                        last_solicited_error_emitted: true
                    }
                );
                self.phase = TurnPhase::idle();
                let _ = ack_tx.send(already_emitted);
            }
            SessionListenerCmd::SyncLeaf(leaf_id) => {
                self.current_leaf_id = leaf_id;
            }
        }
    }

    fn handle_stream_closed(&mut self) {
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
                if let Some(tx) = done_tx.take() {
                    let _ = tx.send(Err(EngineError::Transport(msg)));
                }
            }
            TurnPhase::Unsolicited {
                accumulated_text,
                streaming_emitted,
                ..
            } if !accumulated_text.trim().is_empty() || streaming_emitted => {
                self.finalize_unsolicited_text(accumulated_text);
            }
            TurnPhase::Unsolicited { .. } | TurnPhase::Idle { .. } => {}
        }
    }

    fn handle_quiet_timeout(&mut self) {
        if let TurnPhase::Unsolicited {
            accumulated_text,
            streaming_emitted,
            ..
        } = &self.phase
        {
            if !accumulated_text.trim().is_empty() || *streaming_emitted {
                self.finalize_unsolicited();
            } else {
                self.phase = TurnPhase::idle();
            }
        }
    }

    async fn handle_event(&mut self, ev: DriverEvent) {
        match ev {
            DriverEvent::UserMessageChunk { .. } => {}
            DriverEvent::StreamChunk { text, .. } => {
                self.record_unsolicited_wakeup();
                let timeout = self.runtime.quiet_timeout();
                match &mut self.phase {
                    TurnPhase::Solicited {
                        accumulated_text, ..
                    } => {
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
                            self.runtime.emit_tui(EngineStreamEvent::ThreadStatusChanged {
                                thread_id: self.thread_id.clone(),
                                status: "streaming".to_string(),
                            });
                        }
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
            DriverEvent::ThoughtChunk { text, .. } => {
                if !self.phase.is_solicited() {
                    self.record_unsolicited_wakeup();
                    self.refresh_unsolicited_quiet_if_armed();
                }
                self.runtime.emit_tui(EngineStreamEvent::ThoughtChunk {
                    thread_id: self.thread_id.clone(),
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
                if !self.phase.is_solicited() {
                    self.record_unsolicited_wakeup();
                    self.refresh_unsolicited_quiet_if_armed();
                }
                let ctx = ListenerToolContext {
                    runtime: &self.runtime,
                    observer: self.subagent_observer.as_ref(),
                    thread_id: &self.thread_id,
                    session_id: &self.session_id,
                    solicited_in_flight: self.phase.is_solicited(),
                    solicited_turn_seq: self.solicited_turn_seq,
                    wakeup_seq: self.wakeup_seq,
                };
                self.tool_tracker.handle_tool_call(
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
                self.refresh_unsolicited_quiet_if_armed();
                let ctx = ListenerToolContext {
                    runtime: &self.runtime,
                    observer: self.subagent_observer.as_ref(),
                    thread_id: &self.thread_id,
                    session_id: &self.session_id,
                    solicited_in_flight: self.phase.is_solicited(),
                    solicited_turn_seq: self.solicited_turn_seq,
                    wakeup_seq: self.wakeup_seq,
                };
                self.tool_tracker.handle_tool_call_update(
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
                    && self
                        .runtime
                        .storage
                        .update_thread_title(&self.tid, trimmed)
                        .is_ok()
                {
                    self.runtime.emit_tui(EngineStreamEvent::ThreadTitleUpdated {
                        thread_id: self.thread_id.clone(),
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
                    return;
                }
                if let TurnPhase::Unsolicited {
                    accumulated_text, ..
                } = &self.phase
                {
                    if !accumulated_text.trim().is_empty() {
                        self.finalize_unsolicited();
                    }
                }
                let resolved_usage = if let Ok(mut state) = self.runtime.lock() {
                    match state.active_acp_sessions.get_mut(&self.thread_id) {
                        Some(entry) if entry.session_id == self.session_id => {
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
                    self.runtime
                        .emit_tui(EngineStreamEvent::ContextUsageUpdated {
                            thread_id: self.thread_id.clone(),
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
                if let TurnPhase::Unsolicited { quiet_deadline, .. } = &mut self.phase {
                    *quiet_deadline = None;
                }
                let rt_for_wt = Arc::clone(&self.runtime);
                let tid = self.tid;
                let isolated = tokio::task::spawn_blocking(move || {
                    is_thread_in_isolated_worktree(&rt_for_wt, tid)
                })
                .await
                .unwrap_or(false);
                let mut tool_request = ToolInvocationRequest::new(&tool_name, args.clone())
                    .with_isolated_worktree(isolated)
                    .with_title(&title);
                if let Some(ref k) = kind {
                    tool_request = tool_request.with_kind(k);
                }
                if let Some(ref cn) = claude_tool_name {
                    tool_request = tool_request.with_claude_tool_name(cn);
                }
                let policy_gate = self.runtime.resolve_policy_port_for_thread(self.tid);
                let decision = if let Some(policy) = policy_gate.as_ref() {
                    policy.evaluate_scoped(
                        &AcpSessionId::new(&self.session_id),
                        &AcpThreadId::new(&self.thread_id),
                        &tool_request,
                    )
                } else {
                    PolicyDecision::PromptUser
                };
                match decision {
                    PolicyDecision::Allow => {
                        let option_id = select_permission_option(&options, true);
                        let _ = self
                            .driver
                            .respond_permission(request_id, Some(&option_id))
                            .await;
                        return;
                    }
                    PolicyDecision::Deny => {
                        let option_id = select_permission_option(&options, false);
                        let _ = self
                            .driver
                            .respond_permission(request_id, Some(&option_id))
                            .await;
                        return;
                    }
                    PolicyDecision::PromptUser => {
                        let session_mode = self.runtime.lock().ok().and_then(|state| {
                            state
                                .active_acp_sessions
                                .get(&self.thread_id)
                                .filter(|e| e.session_id == self.session_id)
                                .and_then(|e| e.mode.clone())
                        });
                        if should_auto_allow_for_acp_mode(session_mode.as_deref(), &tool_request) {
                            let option_id = select_permission_option(&options, true);
                            let _ = self
                                .driver
                                .respond_permission(request_id, Some(&option_id))
                                .await;
                            return;
                        }
                    }
                }
                let seq = self.runtime.next_perm_seq.fetch_add(1, Ordering::Relaxed);
                let request_key = format!("{}:{seq}", self.session_id);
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
                if let Ok(mut state) = self.runtime.lock() {
                    state.pending_permissions.insert(
                        request_key.clone(),
                        PendingPermissionRecord {
                            driver: Arc::clone(&self.driver),
                            json_rpc_id: request_id,
                            options,
                            session_id: self.session_id.clone(),
                            thread_id: self.thread_id.clone(),
                            request: tool_request,
                            policy_gate,
                        },
                    );
                }
                let _ = self
                    .runtime
                    .storage
                    .update_thread_status(&self.tid, ThreadStatus::PermissionRequired);
                self.runtime.emit_tui(EngineStreamEvent::ThreadStatusChanged {
                    thread_id: self.thread_id.clone(),
                    status: "permission_required".to_string(),
                });
                self.runtime.emit_tui(EngineStreamEvent::PermissionRequested {
                    request_id: request_key,
                    description,
                    thread_id: Some(self.thread_id.clone()),
                    tool_name: display_tool_name,
                    options: mapped_options,
                });
            }
            DriverEvent::PromptCompleted { usage, .. } => {
                let prev = std::mem::replace(&mut self.phase, TurnPhase::idle());
                let (mut done_tx, accumulated_text) = match prev {
                    TurnPhase::Solicited {
                        done_tx,
                        accumulated_text,
                    } => (done_tx, accumulated_text),
                    TurnPhase::Unsolicited {
                        accumulated_text, ..
                    } => (None, accumulated_text),
                    TurnPhase::Idle { .. } => (None, String::new()),
                };
                if !accumulated_text.is_empty() {
                    match self.runtime.persist_assistant_node(
                        self.tid,
                        self.current_leaf_id,
                        accumulated_text,
                    ) {
                        Ok(new_leaf) => self.current_leaf_id = new_leaf,
                        Err(err) => {
                            let msg = err.to_string();
                            self.runtime
                                .mark_thread_error(self.tid, &self.thread_id, &msg);
                            self.phase = TurnPhase::Idle {
                                last_solicited_error_emitted: true,
                            };
                            if let Some(tx) = done_tx.take() {
                                let _ = tx.send(Err(err));
                            }
                            return;
                        }
                    }
                }
                let billed_tokens = extract_billed_tokens(usage);
                let _ = self
                    .runtime
                    .storage
                    .update_thread_status(&self.tid, ThreadStatus::Idle);
                self.runtime.emit_tui(EngineStreamEvent::TurnCompleted {
                    thread_id: self.thread_id.clone(),
                    billed_tokens,
                });
                self.runtime.emit_tui(EngineStreamEvent::ThreadStatusChanged {
                    thread_id: self.thread_id.clone(),
                    status: "idle".to_string(),
                });
                self.runtime.spawn_background_metadata_refresh();
                self.tool_tracker.finalize_eligible_subagents(
                    &self.runtime,
                    self.subagent_observer.as_ref(),
                    &self.thread_id,
                    self.solicited_turn_seq,
                    self.wakeup_seq,
                    false,
                );
                if let Some(tx) = done_tx.take() {
                    let _ = tx.send(Ok(self.current_leaf_id));
                }
            }
            DriverEvent::Error { message, .. } => {
                self.runtime
                    .mark_thread_error(self.tid, &self.thread_id, &message);
                let prev = std::mem::replace(&mut self.phase, TurnPhase::idle());
                if let TurnPhase::Solicited {
                    done_tx: Some(tx), ..
                } = prev
                {
                    self.phase = TurnPhase::Idle {
                        last_solicited_error_emitted: true,
                    };
                    let _ = tx.send(Err(EngineError::Transport(message)));
                }
            }
            DriverEvent::CurrentModeUpdate {
                current_mode_id, ..
            } => self.apply_mode_update(&current_mode_id),
            DriverEvent::CurrentModelUpdate { model_id, .. } => self.apply_model_update(&model_id),
            DriverEvent::ConfigOptionUpdate { config_options, .. } => {
                self.apply_config_options_update(config_options);
            }
            DriverEvent::AvailableCommandsUpdate { commands, .. } => {
                self.apply_available_commands_update(commands);
            }
            DriverEvent::PlanUpdate { entries, .. } => {
                self.refresh_unsolicited_quiet_if_armed();
                let converted: Vec<PlanEntry> = entries
                    .into_iter()
                    .map(|entry| PlanEntry {
                        content: entry.content,
                        status: PlanEntryStatus::parse_lossy(&entry.status),
                        priority: entry.priority,
                    })
                    .collect();
                sync_session_plan_entries(
                    &self.runtime,
                    &self.thread_id,
                    &self.session_id,
                    converted,
                );
            }
        }
    }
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
        let (tool_tracker, _shutdown_guard) = ListenerToolTracker::new();
        let mut ctx = ListenerContext {
            runtime,
            subagent_observer,
            tid,
            thread_id,
            session_id,
            driver,
            current_leaf_id: initial_leaf_id,
            solicited_turn_seq: 0,
            wakeup_seq: 0,
            phase: TurnPhase::idle(),
            tool_tracker,
        };

        loop {
            let quiet_deadline = ctx.phase.quiet_deadline();
            let sleep_fut = async move {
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
                    ctx.handle_cmd(cmd);
                }
                ev_opt = events.recv() => {
                    let Some(ev) = ev_opt else {
                        ctx.handle_stream_closed();
                        break;
                    };
                    ctx.handle_event(ev).await;
                }
                _ = sleep_fut, if quiet_deadline.is_some() => {
                    ctx.handle_quiet_timeout();
                }
            }
        }
    })
}
