use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use grein_acp::AcpUsage;
use grein_core::port::dto::{
    EngineStreamEvent, ExecutionSpan, PermissionDecisionScope, SpanKind, SpanPhase,
    DEFAULT_MAX_TRACE_SPANS_PER_THREAD, DEFAULT_MAX_TRACE_TURNS,
};
use grein_core::port::outbound::SessionRepository;
use grein_core::Result as CoreResult;
use serde_json::Value;

use super::super::types::{now_epoch_ms, truncate_chars_with_ellipsis};

#[path = "span_collector_subagent.rs"]
mod subagent;
#[path = "span_tracker.rs"]
mod tracker;

pub(super) use tracker::ThreadSpanTracker;
use tracker::{
    classify_status, concise_summary, extract_file_paths, format_scope_label, truncate_bytes_utf8,
    PendingEffects, StatusTransition, MAX_DETAIL_BYTES, MAX_ERROR_CHARS,
};

pub struct SpanCollectorHost {
    storage: Arc<dyn SessionRepository>,
    emitter: Arc<dyn Fn(EngineStreamEvent) + Send + Sync>,
    pub(super) state: Mutex<HashMap<String, ThreadSpanTracker>>,
}

impl SpanCollectorHost {
    pub fn new(
        storage: Arc<dyn SessionRepository>,
        emitter: Arc<dyn Fn(EngineStreamEvent) + Send + Sync>,
    ) -> Self {
        Self {
            storage,
            emitter,
            state: Mutex::new(HashMap::new()),
        }
    }

    pub fn on_stream_event(&self, ev: &EngineStreamEvent) {
        if matches!(
            ev,
            EngineStreamEvent::ExecutionSpanUpdated { .. } | EngineStreamEvent::StreamChunk { .. }
        ) {
            return;
        }
        let now = now_epoch_ms();
        let fx = {
            let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
            let mut fx = PendingEffects::default();
            match ev {
                EngineStreamEvent::UserTurnStarted {
                    thread_id,
                    user_node_id,
                    content,
                    ..
                } => {
                    let tracker = guard.entry(thread_id.clone()).or_default();
                    let trace_id = if user_node_id.trim().is_empty() {
                        format!("turn-{now}-{}", tracker.next_seq())
                    } else {
                        user_node_id.clone()
                    };
                    tracker.open_turn(thread_id, trace_id, concise_summary(content), now, &mut fx);
                }
                EngineStreamEvent::ThreadStatusChanged { thread_id, status } => {
                    let tracker = guard.entry(thread_id.clone()).or_default();
                    match classify_status(status) {
                        StatusTransition::Idle => {
                            tracker.close_active_phase(SpanPhase::Completed, now, &mut fx);
                        }
                        StatusTransition::Error => {
                            tracker.close_active_phase(SpanPhase::Failed, now, &mut fx);
                        }
                        StatusTransition::Phase(name, phase) => {
                            tracker
                                .transition_phase(thread_id, name, phase, None, None, now, &mut fx);
                        }
                        StatusTransition::Ignore => {}
                    }
                }
                EngineStreamEvent::ThoughtChunk { thread_id, content } => {
                    let tracker = guard.entry(thread_id.clone()).or_default();
                    if !tracker.has_active_tool_or_wait() {
                        tracker.on_thought_chunk(thread_id, content, now, &mut fx);
                    }
                }
                EngineStreamEvent::ToolInvoked {
                    thread_id,
                    tool_name,
                    tool_call_id,
                    summary,
                    started_at_ms,
                } => {
                    let tracker = guard.entry(thread_id.clone()).or_default();
                    tracker.on_tool_invoked(
                        thread_id,
                        tool_name,
                        tool_call_id.as_deref(),
                        summary.as_deref(),
                        *started_at_ms,
                        now,
                        &mut fx,
                    );
                }
                EngineStreamEvent::ToolProgress {
                    thread_id,
                    tool_call_id,
                    tool_name,
                    status,
                    summary,
                    output,
                    updated_at_ms,
                } => {
                    let tracker = guard.entry(thread_id.clone()).or_default();
                    if let Some(span_id) =
                        tracker.find_open_tool_span_id(tool_call_id.as_deref(), tool_name)
                    {
                        if let Some(span) = tracker.spans.get_mut(&span_id) {
                            if let Some(sum) = summary.as_deref().and_then(concise_summary) {
                                span.summary = Some(sum);
                            } else if span.summary.is_none() {
                                span.summary = status.as_deref().and_then(concise_summary);
                            }
                            if let Some(out) = output.as_deref().filter(|s| !s.trim().is_empty()) {
                                span.detail = Some(truncate_bytes_utf8(out, MAX_DETAIL_BYTES));
                            }
                            let _ = updated_at_ms;
                            fx.emit_only(span.clone());
                        }
                    }
                }
                EngineStreamEvent::ToolResult {
                    thread_id,
                    tool_name,
                    output,
                    tool_call_id,
                    is_error,
                    completed_at_ms,
                } => {
                    let tracker = guard.entry(thread_id.clone()).or_default();
                    tracker.on_tool_result(
                        tool_name,
                        output,
                        tool_call_id.as_deref(),
                        *is_error,
                        *completed_at_ms,
                        now,
                        &mut fx,
                    );
                }
                EngineStreamEvent::PermissionRequested {
                    request_id,
                    description,
                    thread_id: Some(thread_id),
                    tool_name,
                    ..
                } => {
                    let tracker = guard.entry(thread_id.clone()).or_default();
                    tracker.on_permission_requested(
                        thread_id,
                        request_id,
                        description,
                        tool_name.as_deref(),
                        now,
                        &mut fx,
                    );
                }
                EngineStreamEvent::ShellOutput {
                    thread_id,
                    command,
                    stdout,
                    stderr,
                    exit_code,
                } => {
                    let tracker = guard.entry(thread_id.clone()).or_default();
                    tracker.on_shell_output(
                        thread_id, command, stdout, stderr, *exit_code, now, &mut fx,
                    );
                }
                EngineStreamEvent::SubagentUpdated {
                    thread_id,
                    subagent,
                } => {
                    let tracker = guard.entry(thread_id.clone()).or_default();
                    Self::handle_subagent_updated(tracker, thread_id, subagent, now, &mut fx);
                }
                EngineStreamEvent::SubagentTranscriptUpdated {
                    thread_id,
                    subagent_id,
                    seq,
                    entries,
                    replace,
                    ..
                } => {
                    let tracker = guard.entry(thread_id.clone()).or_default();
                    Self::handle_subagent_transcript(
                        tracker,
                        thread_id,
                        subagent_id,
                        *seq,
                        entries,
                        *replace,
                        now,
                        &mut fx,
                    );
                }
                EngineStreamEvent::TurnCompleted { thread_id, .. } => {
                    let tracker = guard.entry(thread_id.clone()).or_default();
                    Self::handle_terminal_turn(
                        tracker,
                        thread_id,
                        SpanPhase::Completed,
                        None,
                        now,
                        &mut fx,
                    );
                }
                EngineStreamEvent::TurnCancelled { thread_id, .. } => {
                    let tracker = guard.entry(thread_id.clone()).or_default();
                    Self::handle_terminal_turn(
                        tracker,
                        thread_id,
                        SpanPhase::Cancelled,
                        None,
                        now,
                        &mut fx,
                    );
                }
                EngineStreamEvent::ThreadError { thread_id, message } => {
                    let tracker = guard.entry(thread_id.clone()).or_default();
                    let err = Some(truncate_chars_with_ellipsis(
                        message.trim(),
                        MAX_ERROR_CHARS,
                    ));
                    Self::handle_terminal_turn(
                        tracker,
                        thread_id,
                        SpanPhase::Failed,
                        err,
                        now,
                        &mut fx,
                    );
                }
                EngineStreamEvent::ThreadDeleted { thread_id, .. } => {
                    guard.remove(thread_id);
                }
                _ => {}
            }
            fx
        };
        self.flush_effects(fx);
    }

    pub fn record_turn_usage(&self, thread_id: &str, usage: Option<&AcpUsage>) {
        let Some(u) = usage.filter(|u| u.input_tokens > 0 || u.output_tokens > 0) else {
            return;
        };
        let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let tracker = guard.entry(thread_id.to_string()).or_default();
        tracker.pending_usage = Some((u.input_tokens, u.output_tokens));
        if let Some(turn_id) = tracker.active_turn_span_id.clone() {
            if let Some(turn) = tracker.spans.get_mut(&turn_id) {
                turn.input_tokens = Some(u.input_tokens);
                turn.output_tokens = Some(u.output_tokens);
            }
        }
    }

    pub fn note_permission_tool_call(
        &self,
        thread_id: &str,
        request_key: &str,
        tool_call_id: &str,
    ) {
        if request_key.trim().is_empty() || tool_call_id.trim().is_empty() {
            return;
        }
        let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let tracker = guard.entry(thread_id.to_string()).or_default();
        tracker
            .perm_to_tool_call
            .insert(request_key.to_string(), tool_call_id.to_string());
    }

    pub fn on_permission_resolved(
        &self,
        thread_id: &str,
        request_id: &str,
        allow: bool,
        scope: Option<PermissionDecisionScope>,
    ) {
        let now = now_epoch_ms();
        let fx = {
            let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
            let mut fx = PendingEffects::default();
            if let Some(tracker) = guard.get_mut(thread_id) {
                tracker.perm_to_tool_call.remove(request_id);
                let span_id = format!("perm:{request_id}");
                if let Some(span) = tracker.spans.get_mut(&span_id) {
                    if !span.phase.is_terminal() {
                        span.phase = if allow {
                            SpanPhase::Completed
                        } else {
                            SpanPhase::Cancelled
                        };
                        span.ended_at_ms = Some(now.max(span.started_at_ms));
                        let action = if allow { "allowed" } else { "denied" };
                        span.summary = Some(match scope {
                            Some(sc) => format!("{action} ({})", format_scope_label(sc)),
                            None => action.to_string(),
                        });
                        fx.persist_and_emit(span.clone());
                    }
                }
                if tracker
                    .active_phase_span_id
                    .as_ref()
                    .and_then(|id| tracker.spans.get(id))
                    .is_some_and(|s| s.phase == SpanPhase::WaitingPermission)
                {
                    let phase_close = if allow {
                        SpanPhase::Completed
                    } else {
                        SpanPhase::Cancelled
                    };
                    tracker.close_active_phase(phase_close, now, &mut fx);
                }
                if let Some(turn_id) = tracker.active_turn_span_id.clone() {
                    if let Some(turn) = tracker.spans.get_mut(&turn_id) {
                        if turn.phase == SpanPhase::WaitingPermission {
                            turn.phase = SpanPhase::Running;
                            fx.emit_only(turn.clone());
                        }
                    }
                }
            }
            fx
        };
        self.flush_effects(fx);
    }

    pub fn clear_thread(&self, thread_id: &str) {
        let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        guard.remove(thread_id);
    }

    pub fn on_cancel_requested(&self, thread_id: &str) {
        let now = now_epoch_ms();
        let fx = {
            let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
            let mut fx = PendingEffects::default();
            if let Some(tracker) = guard.get_mut(thread_id) {
                tracker.perm_to_tool_call.clear();
                for span in tracker.spans.values_mut() {
                    if span.kind == SpanKind::WaitPermission && !span.phase.is_terminal() {
                        span.phase = SpanPhase::Cancelled;
                        span.ended_at_ms = Some(now.max(span.started_at_ms));
                        span.summary = Some("cancelled".to_string());
                        fx.persist_and_emit(span.clone());
                    }
                }
                if tracker.active_turn_span_id.is_some() {
                    tracker.transition_phase(
                        thread_id,
                        "Cancelling".into(),
                        SpanPhase::Cancelling,
                        None,
                        None,
                        now,
                        &mut fx,
                    );
                }
            }
            fx
        };
        self.flush_effects(fx);
    }

    pub fn note_tool_metadata(
        &self,
        thread_id: &str,
        tool_call_id: &str,
        raw_input: Option<&Value>,
        args: &Value,
    ) {
        if tool_call_id.trim().is_empty() {
            return;
        }
        let paths = extract_file_paths(raw_input, args);
        if paths.is_empty() {
            return;
        }
        let fx = {
            let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
            let mut fx = PendingEffects::default();
            let tracker = guard.entry(thread_id.to_string()).or_default();
            let span_id = format!("tool:{tool_call_id}");
            if let Some(span) = tracker.spans.get_mut(&span_id) {
                let mut changed = false;
                for p in paths {
                    if !span.file_paths.contains(&p) {
                        span.file_paths.push(p);
                        changed = true;
                    }
                }
                if changed {
                    if span.phase.is_terminal() {
                        fx.persist_and_emit(span.clone());
                    } else {
                        fx.emit_only(span.clone());
                    }
                }
            } else {
                tracker
                    .pending_tool_file_paths
                    .insert(tool_call_id.to_string(), paths);
            }
            fx
        };
        self.flush_effects(fx);
    }

    pub fn on_stream_closed(&self, thread_id: &str) {
        let fx = {
            let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
            let mut fx = PendingEffects::default();
            if let Some(tracker) = guard.get_mut(thread_id) {
                tracker.on_stream_closed_now(thread_id, &mut fx);
            }
            fx
        };
        self.flush_effects(fx);
    }

    pub fn list_spans(&self, thread_id: &str) -> CoreResult<Vec<ExecutionSpan>> {
        if thread_id.trim().is_empty() {
            return Ok(Vec::new());
        }
        let persisted = self
            .storage
            .list_execution_spans(thread_id, DEFAULT_MAX_TRACE_TURNS)?;
        let mem_spans: Vec<ExecutionSpan> = {
            let guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
            guard
                .get(thread_id)
                .map(|t| t.spans.values().cloned().collect())
                .unwrap_or_default()
        };

        let mut merged: HashMap<String, ExecutionSpan> = persisted
            .into_iter()
            .map(|s| (s.span_id.clone(), s))
            .collect();
        for span in mem_spans {
            match merged.get(&span.span_id) {
                Some(existing) if existing.phase.is_terminal() && !span.phase.is_terminal() => {}
                _ => {
                    merged.insert(span.span_id.clone(), span);
                }
            }
        }

        let mut trace_started: HashMap<String, u64> = HashMap::new();
        for span in merged.values() {
            trace_started
                .entry(span.trace_id.clone())
                .and_modify(|ts| *ts = (*ts).min(span.started_at_ms))
                .or_insert(span.started_at_ms);
        }
        let mut traces: Vec<(String, u64)> = trace_started.into_iter().collect();
        traces.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| b.0.cmp(&a.0)));
        traces.truncate(DEFAULT_MAX_TRACE_TURNS);
        let allowed_traces: HashSet<String> = traces.into_iter().map(|(id, _)| id).collect();

        let mut out: Vec<ExecutionSpan> = merged
            .into_values()
            .filter(|s| allowed_traces.contains(&s.trace_id))
            .collect();
        out.sort_by(|a, b| {
            a.started_at_ms
                .cmp(&b.started_at_ms)
                .then_with(|| a.parent_span_id.is_some().cmp(&b.parent_span_id.is_some()))
                .then_with(|| a.span_id.cmp(&b.span_id))
        });
        Ok(grein_core::port::dto::span::topological_order_spans(out))
    }

    fn flush_effects(&self, fx: PendingEffects) {
        for (tid, parent_id) in fx.delete_children_of {
            if let Err(err) = self
                .storage
                .delete_execution_spans_by_parent(&tid, &parent_id)
            {
                tracing::debug!(
                    error = %err,
                    thread_id = %tid,
                    parent_span_id = %parent_id,
                    "failed to delete replaced child execution spans"
                );
            }
        }
        for span in &fx.persist {
            if let Err(err) = self.storage.upsert_execution_span(span) {
                tracing::debug!(error = %err, span_id = %span.span_id, "failed to upsert execution span");
            }
        }
        if let Some(tid) = fx.prune_thread {
            if let Err(err) = self.storage.prune_execution_spans(
                &tid,
                DEFAULT_MAX_TRACE_TURNS,
                DEFAULT_MAX_TRACE_SPANS_PER_THREAD,
            ) {
                tracing::debug!(error = %err, thread_id = %tid, "failed to prune execution spans");
            }
        }
        for span in fx.emit {
            (self.emitter)(EngineStreamEvent::ExecutionSpanUpdated {
                thread_id: span.thread_id.clone(),
                span: Box::new(span),
            });
        }
    }

    fn handle_terminal_turn(
        tracker: &mut ThreadSpanTracker,
        thread_id: &str,
        terminal_phase: SpanPhase,
        error: Option<String>,
        now: u64,
        fx: &mut PendingEffects,
    ) {
        tracker.close_all_open(terminal_phase, error, now, fx);
        tracker.trim_in_memory_turns();
        if !fx.persist.is_empty() {
            fx.prune_thread = Some(thread_id.to_string());
        }
    }
}
