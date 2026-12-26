use std::sync::atomic::Ordering;
use std::sync::Arc;

use grein_acp::{
    AgentDriver, DriverEvent, PolicyDecision, SessionId as AcpSessionId, ThreadId as AcpThreadId,
    ToolInvocationRequest,
};
use grein_core::model::{NodeId, ThreadId, ThreadStatus};
use grein_core::port::dto::{ContextUsage, EngineStreamEvent, PermissionOption, PlanEntry, PlanEntryStatus};
use tokio::sync::mpsc;

use crate::subagent_watch::SubagentObserverPort;

use super::super::types::{format_permission_description, select_permission_option, EngineError};
pub(super) use super::listener_meta::is_thread_in_isolated_worktree;
use super::listener_meta::{
    drain_local_command_outputs, extract_billed_tokens, is_cancel_stop_reason,
    should_auto_allow_for_acp_mode,
};
use super::listener_tools::{
    sync_session_plan_entries, ListenerToolContext, ListenerToolTracker, ToolCallInput,
    ToolCallUpdateInput,
};
use super::listener_unsolicited::{TurnPhase, UnsolicitedActivityTracker};
use super::{EngineRuntime, PendingPermissionRecord, SessionListenerCmd};

pub(super) struct ListenerContext {
    pub(super) runtime: Arc<EngineRuntime>,
    pub(super) subagent_observer: Arc<dyn SubagentObserverPort>,
    pub(super) tid: ThreadId,
    pub(super) thread_id: String,
    pub(super) session_id: String,
    driver: Arc<dyn AgentDriver>,
    pub(super) current_leaf_id: NodeId,
    pub(super) solicited_turn_seq: u64,
    pub(super) wakeup_seq: u64,
    pub(super) phase: TurnPhase,
    pub(super) awaiting_permission: bool,
    pub(super) user_chunk_buf: String,
    pub(super) tool_tracker: ListenerToolTracker,
    pub(super) unsolicited_tracker: UnsolicitedActivityTracker,
}

impl ListenerContext {
    pub(super) fn reload_active_leaf_or_current(&self) -> NodeId {
        self.runtime
            .storage
            .get_thread(&self.tid)
            .ok()
            .flatten()
            .map(|t| t.active_leaf_id)
            .unwrap_or(self.current_leaf_id)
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
        self.awaiting_permission = false;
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
        let _ = ack_tx.send(already_emitted);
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
                    self.runtime.emit_tui(EngineStreamEvent::ThreadStatusChanged {
                        thread_id: self.thread_id.clone(),
                        status: "waiting".to_string(),
                    });
                }
            }
            self.arm_unsolicited_quiet();
        }
    }

    fn handle_cmd(&mut self, cmd: SessionListenerCmd) {
        match cmd {
            SessionListenerCmd::PrepareSolicited { reply_tx } => {
                if let TurnPhase::Unsolicited {
                    accumulated_text,
                    streaming_emitted,
                    wakeup_active,
                    ..
                } = &self.phase
                {
                    if !accumulated_text.trim().is_empty() || *streaming_emitted || *wakeup_active {
                        self.finalize_unsolicited();
                    } else {
                        self.unsolicited_tracker.reset();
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
                let _ = ack_tx.send(());
            }
            SessionListenerCmd::AbortSolicited { ack_tx } => {
                self.abort_solicited_with_reason(ack_tx, "turn aborted");
            }
            SessionListenerCmd::CancelSolicited { ack_tx } => {
                self.abort_solicited_with_reason(ack_tx, "cancelled");
            }
            SessionListenerCmd::CancelUnsolicited => {
                self.cancel_unsolicited_if_active();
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

    fn handle_stream_closed(&mut self) {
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
        self.runtime.span_collector.on_stream_closed(&self.thread_id);
    }

    fn push_stream_text(&mut self, text: String) {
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
                    self.runtime.emit_tui(EngineStreamEvent::ThreadStatusChanged {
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
                    self.runtime.emit_tui(EngineStreamEvent::ThreadStatusChanged {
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

    async fn handle_event(&mut self, ev: DriverEvent) {
        match ev {
            DriverEvent::UserMessageChunk { text, .. } => {
                if let Some(extracted) = drain_local_command_outputs(&mut self.user_chunk_buf, &text) {
                    self.push_stream_text(extracted);
                }
            }
            DriverEvent::StreamChunk {
                text,
                parent_tool_use_id,
                ..
            } => {
                if let Some(pid) = parent_tool_use_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let is_solicited = self.phase.is_solicited();
                    if !is_solicited {
                        self.record_unsolicited_wakeup();
                        self.arm_unsolicited_quiet();
                    }
                    let ctx = ListenerToolContext {
                        runtime: &self.runtime,
                        observer: self.subagent_observer.as_ref(),
                        thread_id: &self.thread_id,
                        session_id: &self.session_id,
                        solicited_in_flight: is_solicited,
                        solicited_turn_seq: self.solicited_turn_seq,
                        wakeup_seq: self.wakeup_seq,
                    };
                    self.tool_tracker.handle_child_stream_chunk(&ctx, pid, &text);
                } else {
                    self.push_stream_text(text);
                }
            }
            DriverEvent::ThoughtChunk {
                text,
                parent_tool_use_id,
                ..
            } => {
                let is_solicited = self.phase.is_solicited();
                if !is_solicited {
                    self.record_unsolicited_wakeup();
                    self.arm_unsolicited_quiet();
                }
                if let Some(pid) = parent_tool_use_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let ctx = ListenerToolContext {
                        runtime: &self.runtime,
                        observer: self.subagent_observer.as_ref(),
                        thread_id: &self.thread_id,
                        session_id: &self.session_id,
                        solicited_in_flight: is_solicited,
                        solicited_turn_seq: self.solicited_turn_seq,
                        wakeup_seq: self.wakeup_seq,
                    };
                    self.tool_tracker.handle_child_thought_chunk(&ctx, pid, &text);
                } else {
                    self.runtime.emit_tui(EngineStreamEvent::ThoughtChunk {
                        thread_id: self.thread_id.clone(),
                        content: text,
                    });
                }
            }
            DriverEvent::ToolCall {
                tool_call_id,
                name,
                title,
                args,
                claude_tool_name,
                kind,
                raw_input,
                parent_tool_use_id,
                ..
            } => {
                let is_solicited = self.phase.is_solicited();
                if !is_solicited {
                    self.record_unsolicited_wakeup();
                    self.arm_unsolicited_quiet();
                }
                self.unsolicited_tracker.on_tool_call(
                    &tool_call_id,
                    &name,
                    claude_tool_name.as_deref(),
                    parent_tool_use_id.as_deref(),
                    is_solicited,
                );
                let ctx = ListenerToolContext {
                    runtime: &self.runtime,
                    observer: self.subagent_observer.as_ref(),
                    thread_id: &self.thread_id,
                    session_id: &self.session_id,
                    solicited_in_flight: is_solicited,
                    solicited_turn_seq: self.solicited_turn_seq,
                    wakeup_seq: self.wakeup_seq,
                };
                self.runtime
                    .capture_pre_tool_snapshot(&self.thread_id, &tool_call_id, &name, kind.as_deref(), claude_tool_name.as_deref(), raw_input.as_ref().unwrap_or(&args))
                    .await;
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
                kind: _,
                raw_input,
                parent_tool_use_id,
                ..
            } => {
                let is_solicited = self.phase.is_solicited();
                if !is_solicited {
                    self.record_unsolicited_wakeup();
                    self.arm_unsolicited_quiet();
                }
                self.unsolicited_tracker.on_tool_call_update(
                    &tool_call_id,
                    &status,
                    parent_tool_use_id.as_deref(),
                );
                let ctx = ListenerToolContext {
                    runtime: &self.runtime,
                    observer: self.subagent_observer.as_ref(),
                    thread_id: &self.thread_id,
                    session_id: &self.session_id,
                    solicited_in_flight: is_solicited,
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
                let finalized_unsolicited = if matches!(self.phase, TurnPhase::Unsolicited { .. }) {
                    if self.unsolicited_has_active_work() {
                        self.arm_unsolicited_quiet();
                        false
                    } else if let TurnPhase::Unsolicited {
                        accumulated_text, ..
                    } = &self.phase
                    {
                        if !accumulated_text.trim().is_empty() {
                            self.finalize_unsolicited();
                            true
                        } else {
                            self.arm_unsolicited_quiet();
                            false
                        }
                    } else {
                        false
                    }
                } else {
                    false
                };
                if !finalized_unsolicited {
                    self.enter_unsolicited_if_idle();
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
                tool_call_id,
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
                let worktree_root = tokio::task::spawn_blocking(move || {
                    if !is_thread_in_isolated_worktree(&rt_for_wt, tid) {
                        return None;
                    }
                    let thread = rt_for_wt.storage.get_thread(&tid).ok().flatten()?;
                    let raw = thread.cwd.as_deref().map(str::trim).filter(|s| !s.is_empty())?;
                    let path = std::path::PathBuf::from(raw);
                    Some(std::fs::canonicalize(&path).unwrap_or(path))
                })
                .await
                .unwrap_or(None);
                let mut tool_request = ToolInvocationRequest::new(&tool_name, args.clone())
                    .with_isolated_worktree(worktree_root.is_some())
                    .with_title(&title);
                if let Some(root) = worktree_root {
                    tool_request = tool_request.with_worktree_root(root);
                }
                if let Some(ref k) = kind {
                    tool_request = tool_request.with_kind(k);
                }
                if let Some(ref cn) = claude_tool_name {
                    tool_request = tool_request.with_claude_tool_name(cn);
                }
                let policy_gate = self.runtime.resolve_policy_port_for_thread(self.tid);
                let decision = match policy_gate {
                    Some(ref policy) => {
                        let policy = Arc::clone(policy);
                        let (sid, tid, req) = (AcpSessionId::new(&self.session_id), AcpThreadId::new(&self.thread_id), tool_request.clone());
                        tokio::task::spawn_blocking(move || policy.evaluate_scoped(&sid, &tid, &req))
                            .await
                            .unwrap_or(PolicyDecision::PromptUser)
                    }
                    None => PolicyDecision::PromptUser,
                };
                if !matches!(decision, PolicyDecision::Deny) {
                    self.runtime
                        .capture_pre_tool_snapshot(&self.thread_id, &tool_call_id, &tool_name, kind.as_deref(), claude_tool_name.as_deref(), &args)
                        .await;
                }
                match decision {
                    PolicyDecision::Allow => {
                        let option_id = select_permission_option(&options, true);
                        let _ = self
                            .driver
                            .respond_permission(request_id, Some(&option_id))
                            .await;
                        self.arm_unsolicited_quiet();
                        return;
                    }
                    PolicyDecision::Deny => {
                        let option_id = select_permission_option(&options, false);
                        let _ = self
                            .driver
                            .respond_permission(request_id, Some(&option_id))
                            .await;
                        self.arm_unsolicited_quiet();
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
                            self.arm_unsolicited_quiet();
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
                if matches!(self.phase, TurnPhase::Idle { .. }) {
                    self.record_unsolicited_wakeup();
                }
                match &mut self.phase {
                    TurnPhase::Solicited {
                        streaming_emitted, ..
                    }
                    | TurnPhase::Unsolicited {
                        streaming_emitted, ..
                    } => {
                        *streaming_emitted = false;
                        self.awaiting_permission = true;
                    }
                    TurnPhase::Idle { .. } => {}
                }
                let _ = self
                    .runtime
                    .storage
                    .update_thread_status(&self.tid, ThreadStatus::PermissionRequired);
                self.runtime.emit_tui(EngineStreamEvent::ThreadStatusChanged {
                    thread_id: self.thread_id.clone(),
                    status: "permission_required".to_string(),
                });
                self.runtime.span_collector.note_permission_tool_call(&self.thread_id, &request_key, &tool_call_id);
                self.runtime.emit_tui(EngineStreamEvent::PermissionRequested {
                    request_id: request_key,
                    description,
                    thread_id: Some(self.thread_id.clone()),
                    tool_name: display_tool_name,
                    options: mapped_options,
                });
            }
            DriverEvent::PromptCompleted {
                stop_reason,
                usage,
                ..
            } => {
                self.user_chunk_buf.clear();
                self.awaiting_permission = false;
                self.unsolicited_tracker.reset();
                if let Ok(mut state) = self.runtime.lock() {
                    EngineRuntime::prune_pending_permissions_locked(
                        &mut state,
                        Some(&self.thread_id),
                        Some(&self.session_id),
                    );
                }
                let prev = std::mem::replace(&mut self.phase, TurnPhase::idle());
                let is_solicited = prev.is_solicited();
                let was_idle = matches!(prev, TurnPhase::Idle { .. });
                let (mut done_tx, accumulated_text) = match prev {
                    TurnPhase::Solicited {
                        done_tx,
                        accumulated_text,
                        ..
                    } => (done_tx, accumulated_text),
                    TurnPhase::Unsolicited {
                        accumulated_text, ..
                    } => (None, accumulated_text),
                    TurnPhase::Idle { .. } => (None, String::new()),
                };
                let has_persistable_text = if is_solicited {
                    !accumulated_text.is_empty()
                } else {
                    !accumulated_text.trim().is_empty()
                };
                if has_persistable_text {
                    let parent_leaf = if is_solicited {
                        self.current_leaf_id
                    } else {
                        self.reload_active_leaf_or_current()
                    };
                    match self.runtime.persist_assistant_node(
                        self.tid,
                        parent_leaf,
                        accumulated_text,
                    ) {
                        Ok(new_leaf) => self.current_leaf_id = new_leaf,
                        Err(err) => {
                            let msg = err.to_string();
                            self.runtime
                                .mark_thread_error(self.tid, &self.thread_id, &msg);
                            self.phase = TurnPhase::Idle {
                                last_solicited_error_emitted: true,
                                last_solicited_completed_emitted: false,
                            };
                            if let Some(tx) = done_tx.take() {
                                let _ = tx.send(Err(err));
                            }
                            return;
                        }
                    }
                }
                if is_solicited {
                    self.phase = TurnPhase::idle_after_solicited_completed();
                }
                let is_cancelled = is_cancel_stop_reason(&stop_reason);
                if !was_idle {
                    self.runtime.span_collector.record_turn_usage(&self.thread_id, usage.as_ref());
                    let billed_tokens = extract_billed_tokens(usage);
                    let _ = self
                        .runtime
                        .storage
                        .update_thread_status(&self.tid, ThreadStatus::Idle);
                    if is_cancelled {
                        self.runtime.emit_tui(EngineStreamEvent::TurnCancelled {
                            thread_id: self.thread_id.clone(),
                            stop_reason: Some(stop_reason.clone()),
                            billed_tokens,
                        });
                    } else {
                        self.runtime.emit_tui(EngineStreamEvent::TurnCompleted {
                            thread_id: self.thread_id.clone(),
                            billed_tokens,
                        });
                    }
                    self.runtime.emit_tui(EngineStreamEvent::ThreadStatusChanged {
                        thread_id: self.thread_id.clone(),
                        status: "idle".to_string(),
                    });
                    self.runtime.spawn_background_metadata_refresh();
                }
                if is_cancelled {
                    self.tool_tracker.fail_active_subagents(
                        &self.runtime,
                        self.subagent_observer.as_ref(),
                        &self.thread_id,
                        &stop_reason,
                        false,
                    );
                } else {
                    self.tool_tracker.finalize_eligible_subagents(
                        &self.runtime,
                        self.subagent_observer.as_ref(),
                        &self.thread_id,
                        self.solicited_turn_seq,
                        self.wakeup_seq,
                        false,
                    );
                }
                self.runtime
                    .reconcile_parent_idle(&self.thread_id, is_cancelled);
                let (cached_opts, cached_cmds) = if let Ok(state) = self.runtime.lock() {
                    state
                        .active_acp_sessions
                        .get(&self.thread_id)
                        .filter(|e| e.session_id == self.session_id)
                        .map(|e| (e.config_options.clone(), e.available_commands.clone()))
                        .unwrap_or_default()
                } else {
                    (Vec::new(), Vec::new())
                };
                if !cached_opts.is_empty() {
                    self.runtime.emit_tui(EngineStreamEvent::AgentConfigUpdated {
                        thread_id: self.thread_id.clone(),
                        config_options: cached_opts,
                    });
                }
                if !cached_cmds.is_empty() {
                    self.runtime.emit_tui(EngineStreamEvent::AgentCommandsUpdated {
                        thread_id: self.thread_id.clone(),
                        commands: cached_cmds,
                    });
                }
                if let Some(tx) = done_tx.take() {
                    let _ = tx.send(Ok(self.current_leaf_id));
                }
            }
            DriverEvent::Error { message, .. } => {
                self.user_chunk_buf.clear();
                self.awaiting_permission = false;
                self.unsolicited_tracker.reset();
                if let Ok(mut state) = self.runtime.lock() {
                    EngineRuntime::prune_pending_permissions_locked(
                        &mut state,
                        Some(&self.thread_id),
                        Some(&self.session_id),
                    );
                }
                self.runtime
                    .mark_thread_error(self.tid, &self.thread_id, &message);
                self.tool_tracker.fail_active_subagents(
                    &self.runtime,
                    self.subagent_observer.as_ref(),
                    &self.thread_id,
                    &message,
                    false,
                );
                self.runtime.reconcile_parent_idle(&self.thread_id, true);
                let prev = std::mem::replace(&mut self.phase, TurnPhase::idle());
                if let TurnPhase::Solicited {
                    done_tx: Some(tx), ..
                } = prev
                {
                    self.phase = TurnPhase::Idle {
                        last_solicited_error_emitted: true,
                        last_solicited_completed_emitted: false,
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
                self.apply_available_commands_update(commands).await;
            }
            DriverEvent::PlanUpdate { entries, .. } => {
                self.arm_unsolicited_quiet();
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
    subagent_observer.bind_thread_session(&thread_id, &session_id, None);
    tokio::spawn(async move {
        let tool_tracker = ListenerToolTracker::new();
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
            awaiting_permission: false,
            user_chunk_buf: String::new(),
            tool_tracker,
            unsolicited_tracker: UnsolicitedActivityTracker::default(),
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
                biased;
                ev_opt = events.recv() => {
                    let Some(ev) = ev_opt else {
                        ctx.handle_stream_closed();
                        break;
                    };
                    ctx.handle_event(ev).await;
                }
                cmd_opt = cmd_rx.recv() => {
                    let Some(cmd) = cmd_opt else {
                        break;
                    };
                    ctx.handle_cmd(cmd);
                }
                _ = sleep_fut, if quiet_deadline.is_some() => {
                    ctx.handle_quiet_timeout();
                }
            }
        }
    })
}
