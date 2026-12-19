use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use grein_acp::AcpUsage;
use grein_core::port::dto::{
    EngineStreamEvent, ExecutionSpan, PermissionDecisionScope, SpanPhase,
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

use tracker::{
    classify_status, concise_summary, extract_file_paths, format_scope_label,
    truncate_bytes_utf8, PendingEffects, StatusTransition, ThreadSpanTracker, MAX_DETAIL_BYTES,
    MAX_ERROR_CHARS,
};

pub struct SpanCollectorHost {
    storage: Arc<dyn SessionRepository>,
    emitter: Arc<dyn Fn(EngineStreamEvent) + Send + Sync>,
    state: Mutex<HashMap<String, ThreadSpanTracker>>,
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
        if matches!(ev, EngineStreamEvent::ExecutionSpanUpdated { .. }) {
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
                            tracker.transition_phase(thread_id, name, phase, None, None, now, &mut fx);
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
                EngineStreamEvent::SubagentUpdated { thread_id, subagent } => {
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
                    let err = Some(truncate_chars_with_ellipsis(message.trim(), MAX_ERROR_CHARS));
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

    pub fn note_permission_tool_call(&self, thread_id: &str, request_key: &str, tool_call_id: &str) {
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

        let mut merged: HashMap<String, ExecutionSpan> =
            persisted.into_iter().map(|s| (s.span_id.clone(), s)).collect();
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

#[cfg(test)]
mod tests {
    use super::*;
    use grein_core::model::{AuthorRole, ConversationNode};
    use grein_core::port::dto::{
        SubagentSnapshot, SubagentStatus, SubagentTranscriptEntry, SubagentTranscriptEntryKind,
    };
    use grein_core::storage::sqlite::SqliteStorage;
    use grein_core::model::ThreadId;
    use serde_json::json;

    fn setup_collector() -> (
        Arc<SqliteStorage>,
        String,
        SpanCollectorHost,
        Arc<Mutex<Vec<EngineStreamEvent>>>,
    ) {
        let storage = Arc::new(SqliteStorage::in_memory().expect("sqlite"));
        let root = ConversationNode::new_root(AuthorRole::User, "root");
        storage.insert_node(&root).expect("node");
        let tid = storage
            .create_thread(root.id.0, ThreadId::new().0)
            .expect("thread")
            .to_string();
        let emitted = Arc::new(Mutex::new(Vec::new()));
        let emitted_ref = Arc::clone(&emitted);
        let host = SpanCollectorHost::new(
            Arc::clone(&storage) as Arc<dyn SessionRepository>,
            Arc::new(move |ev| emitted_ref.lock().unwrap().push(ev)),
        );
        (storage, tid, host, emitted)
    }

    #[test]
    fn turn_tool_permission_allow_and_deny_usage_and_sqlite_merge() {
        let (storage, tid, host, emitted) = setup_collector();

        host.on_stream_event(&EngineStreamEvent::UserTurnStarted {
            thread_id: tid.clone(),
            queue_id: None,
            user_node_id: "u-1".into(),
            content: "inspect src/lib.rs".into(),
            attachment_count: 0,
        });
        host.on_stream_event(&EngineStreamEvent::ThreadStatusChanged {
            thread_id: tid.clone(),
            status: "connecting".into(),
        });
        host.on_stream_event(&EngineStreamEvent::ThoughtChunk {
            thread_id: tid.clone(),
            content: "reading code".into(),
        });
        host.note_tool_metadata(&tid, "tc-1", Some(&json!({"TargetFile": "src/lib.rs"})), &json!({}));
        host.on_stream_event(&EngineStreamEvent::ToolInvoked {
            thread_id: tid.clone(),
            tool_name: "Edit".into(),
            tool_call_id: Some("tc-1".into()),
            summary: Some("edit lib".into()),
            started_at_ms: Some(100),
        });
        host.note_permission_tool_call(&tid, "sess:1", "tc-1");
        host.on_stream_event(&EngineStreamEvent::PermissionRequested {
            request_id: "sess:1".into(),
            description: "Edit src/lib.rs".into(),
            thread_id: Some(tid.clone()),
            tool_name: Some("Edit".into()),
            options: Vec::new(),
        });
        host.on_stream_event(&EngineStreamEvent::ThoughtChunk {
            thread_id: tid.clone(),
            content: "ignored during tool".into(),
        });
        host.on_permission_resolved(&tid, "sess:1", true, Some(PermissionDecisionScope::Once));
        host.note_permission_tool_call(&tid, "sess:2", "tc-1");
        host.on_stream_event(&EngineStreamEvent::PermissionRequested {
            request_id: "sess:2".into(),
            description: "Confirm".into(),
            thread_id: Some(tid.clone()),
            tool_name: Some("Edit".into()),
            options: Vec::new(),
        });
        host.on_permission_resolved(&tid, "sess:2", false, Some(PermissionDecisionScope::Deny));
        host.on_stream_event(&EngineStreamEvent::ToolResult {
            thread_id: tid.clone(),
            tool_name: "Edit".into(),
            output: "ok".into(),
            tool_call_id: Some("tc-1".into()),
            is_error: false,
            completed_at_ms: Some(250),
        });
        host.record_turn_usage(
            &tid,
            Some(&AcpUsage {
                input_tokens: 120,
                output_tokens: 45,
                total_tokens: 165,
                ..Default::default()
            }),
        );
        host.on_stream_event(&EngineStreamEvent::TurnCompleted {
            thread_id: tid.clone(),
            billed_tokens: Some(165),
        });

        let before_count = emitted.lock().unwrap().len();
        if let Some(EngineStreamEvent::ExecutionSpanUpdated { span, .. }) =
            emitted.lock().unwrap().first().cloned()
        {
            host.on_stream_event(&EngineStreamEvent::ExecutionSpanUpdated {
                thread_id: tid.clone(),
                span,
            });
        }
        assert_eq!(emitted.lock().unwrap().len(), before_count);

        let spans = host.list_spans(&tid).expect("list_spans");
        let turn = spans.iter().find(|s| s.span_id == "turn:u-1").expect("turn");
        assert_eq!(turn.phase, SpanPhase::Completed);
        assert_eq!(turn.input_tokens, Some(120));
        assert_eq!(turn.output_tokens, Some(45));
        let tool = spans.iter().find(|s| s.span_id == "tool:tc-1").expect("tool");
        assert_eq!(tool.parent_span_id.as_deref(), Some("turn:u-1"));
        assert_eq!(tool.file_paths, vec!["src/lib.rs".to_string()]);
        let perm1 = spans.iter().find(|s| s.span_id == "perm:sess:1").expect("perm1");
        assert_eq!(perm1.parent_span_id.as_deref(), Some("tool:tc-1"));
        assert_eq!(perm1.phase, SpanPhase::Completed);
        assert_eq!(perm1.summary.as_deref(), Some("allowed (once)"));
        let perm2 = spans.iter().find(|s| s.span_id == "perm:sess:2").expect("perm2");
        assert_eq!(perm2.phase, SpanPhase::Cancelled);
        assert_eq!(perm2.summary.as_deref(), Some("denied (deny)"));
        assert!(!spans.iter().any(|s| s.detail.as_deref() == Some("ignored during tool")));

        let fresh_host = SpanCollectorHost::new(
            Arc::clone(&storage) as Arc<dyn SessionRepository>,
            Arc::new(|_| {}),
        );
        fresh_host.on_stream_event(&EngineStreamEvent::UserTurnStarted {
            thread_id: tid.clone(),
            queue_id: None,
            user_node_id: "u-2".into(),
            content: "second".into(),
            attachment_count: 0,
        });
        let merged = fresh_host.list_spans(&tid).expect("merged");
        assert!(merged.iter().any(|s| s.span_id == "turn:u-1" && s.phase == SpanPhase::Completed));
        assert!(merged.iter().any(|s| s.span_id == "turn:u-2" && s.phase == SpanPhase::Running));
    }

    #[test]
    fn subagent_dedup_transcript_replace_and_cancel_autoclose() {
        let (_storage, tid, host, _emitted) = setup_collector();

        host.on_stream_event(&EngineStreamEvent::UserTurnStarted {
            thread_id: tid.clone(),
            queue_id: None,
            user_node_id: "u-cancel".into(),
            content: "delegate".into(),
            attachment_count: 0,
        });
        host.on_stream_event(&EngineStreamEvent::ToolInvoked {
            thread_id: tid.clone(),
            tool_name: "Agent".into(),
            tool_call_id: Some("sa-1".into()),
            summary: None,
            started_at_ms: Some(10),
        });
        host.on_stream_event(&EngineStreamEvent::SubagentUpdated {
            thread_id: tid.clone(),
            subagent: SubagentSnapshot {
                id: "sa-1".into(),
                role: "Researcher".into(),
                agent_type: "research".into(),
                model: None,
                activity: Some("searching".into()),
                status: SubagentStatus::Running,
                started_at_ms: 10,
            },
        });
        let entry = SubagentTranscriptEntry {
            kind: SubagentTranscriptEntryKind::ToolCall,
            title: "Read".into(),
            detail: Some("src/main.rs".into()),
            timestamp_ms: Some(20),
        };
        host.on_stream_event(&EngineStreamEvent::SubagentTranscriptUpdated {
            thread_id: tid.clone(),
            subagent_id: "sa-1".into(),
            seq: 1,
            entries: vec![entry.clone()],
            replace: false,
            has_rich_log: true,
        });
        host.on_stream_event(&EngineStreamEvent::SubagentTranscriptUpdated {
            thread_id: tid.clone(),
            subagent_id: "sa-1".into(),
            seq: 1,
            entries: vec![entry],
            replace: false,
            has_rich_log: true,
        });
        host.on_stream_event(&EngineStreamEvent::SubagentTranscriptUpdated {
            thread_id: tid.clone(),
            subagent_id: "sa-1".into(),
            seq: 2,
            entries: vec![SubagentTranscriptEntry {
                kind: SubagentTranscriptEntryKind::ToolCall,
                title: "Grep".into(),
                detail: Some("pattern".into()),
                timestamp_ms: Some(30),
            }],
            replace: true,
            has_rich_log: true,
        });
        host.on_stream_event(&EngineStreamEvent::ToolInvoked {
            thread_id: tid.clone(),
            tool_name: "Bash".into(),
            tool_call_id: Some("tc-open".into()),
            summary: None,
            started_at_ms: Some(40),
        });
        host.on_cancel_requested(&tid);
        host.on_stream_event(&EngineStreamEvent::TurnCancelled {
            thread_id: tid.clone(),
            stop_reason: Some("cancelled".into()),
            billed_tokens: None,
        });

        let spans = host.list_spans(&tid).expect("spans");
        assert!(!spans.iter().any(|s| s.span_id == "tool:sa-1"));
        assert!(!spans.iter().any(|s| s.name == "Read"));
        assert_eq!(spans.iter().filter(|s| s.name == "Grep").count(), 1);
        assert!(spans.iter().all(|s| s.phase.is_terminal()));
        let turn = spans.iter().find(|s| s.span_id == "turn:u-cancel").unwrap();
        assert_eq!(turn.phase, SpanPhase::Cancelled);
    }

    #[test]
    fn clear_thread_removes_in_memory_state() {
        let (_storage, tid, host, _emitted) = setup_collector();
        host.on_stream_event(&EngineStreamEvent::UserTurnStarted {
            thread_id: tid.clone(),
            queue_id: None,
            user_node_id: "u-mem".into(),
            content: "hello".into(),
            attachment_count: 0,
        });
        host.on_stream_event(&EngineStreamEvent::ToolInvoked {
            thread_id: tid.clone(),
            tool_name: "Read".into(),
            tool_call_id: Some("tc-mem".into()),
            summary: None,
            started_at_ms: Some(10),
        });
        assert_eq!(host.list_spans(&tid).expect("spans").len(), 2);

        host.clear_thread(&tid);
        assert!(host.list_spans(&tid).expect("spans after clear").is_empty());
    }

    #[test]
    fn permission_denied_closes_waiting_phase_as_cancelled_and_restores_turn_running() {
        let (_storage, tid, host, emitted) = setup_collector();
        host.on_stream_event(&EngineStreamEvent::UserTurnStarted {
            thread_id: tid.clone(),
            queue_id: None,
            user_node_id: "u-perm".into(),
            content: "run".into(),
            attachment_count: 0,
        });
        host.on_stream_event(&EngineStreamEvent::ThreadStatusChanged {
            thread_id: tid.clone(),
            status: "permission_required".into(),
        });
        host.on_stream_event(&EngineStreamEvent::PermissionRequested {
            request_id: "req-deny".into(),
            description: "Confirm".into(),
            thread_id: Some(tid.clone()),
            tool_name: Some("Bash".into()),
            options: Vec::new(),
        });
        let mid_spans = host.list_spans(&tid).expect("mid_spans");
        assert_eq!(
            mid_spans.iter().find(|s| s.span_id == "turn:u-perm").unwrap().phase,
            SpanPhase::WaitingPermission
        );

        host.on_permission_resolved(&tid, "req-deny", false, Some(PermissionDecisionScope::Deny));

        let spans = host.list_spans(&tid).expect("spans");
        let perm = spans.iter().find(|s| s.span_id == "perm:req-deny").expect("perm");
        assert_eq!(perm.phase, SpanPhase::Cancelled);
        let wait_phase = spans
            .iter()
            .find(|s| s.kind == grein_core::port::dto::SpanKind::Phase && s.name == "WaitingPermission")
            .expect("waiting phase");
        assert_eq!(wait_phase.phase, SpanPhase::Cancelled);
        let turn = spans.iter().find(|s| s.span_id == "turn:u-perm").expect("turn");
        assert_eq!(turn.phase, SpanPhase::Running);

        let last_turn_ev = emitted
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find_map(|ev| match ev {
                EngineStreamEvent::ExecutionSpanUpdated { span, .. }
                    if span.span_id == "turn:u-perm" =>
                {
                    Some(span.phase)
                }
                _ => None,
            });
        assert_eq!(last_turn_ev, Some(SpanPhase::Running));
    }

    #[test]
    fn subagent_transcript_replace_deletes_persisted_child_spans() {
        use grein_core::port::dto::{SubagentTranscriptEntry, SubagentTranscriptEntryKind};
        let (storage, tid, host, _emitted) = setup_collector();

        host.on_stream_event(&EngineStreamEvent::UserTurnStarted {
            thread_id: tid.clone(),
            queue_id: None,
            user_node_id: "u-rep".into(),
            content: "go".into(),
            attachment_count: 0,
        });
        host.on_stream_event(&EngineStreamEvent::SubagentTranscriptUpdated {
            thread_id: tid.clone(),
            subagent_id: "sa-rep".into(),
            has_rich_log: false,
            seq: 1,
            replace: false,
            entries: vec![
                SubagentTranscriptEntry {
                    kind: SubagentTranscriptEntryKind::ToolCall,
                    title: "Read".into(),
                    detail: Some("a.rs".into()),
                    timestamp_ms: Some(10),
                },
                SubagentTranscriptEntry {
                    kind: SubagentTranscriptEntryKind::Message,
                    title: "Summary".into(),
                    detail: Some("ok".into()),
                    timestamp_ms: Some(11),
                },
                SubagentTranscriptEntry {
                    kind: SubagentTranscriptEntryKind::ToolCall,
                    title: "Grep".into(),
                    detail: Some("b.rs".into()),
                    timestamp_ms: Some(12),
                },
            ],
        });
        assert!(
            !storage
                .list_execution_spans(&tid, 10)
                .expect("pre-replace sqlite")
                .iter()
                .filter(|s| s.parent_span_id.as_deref() == Some("subagent:sa-rep"))
                .collect::<Vec<_>>()
                .is_empty(),
            "pre-replace batch must persist child spans in sqlite"
        );

        host.on_stream_event(&EngineStreamEvent::SubagentTranscriptUpdated {
            thread_id: tid.clone(),
            subagent_id: "sa-rep".into(),
            has_rich_log: false,
            seq: 2,
            replace: true,
            entries: vec![SubagentTranscriptEntry {
                kind: SubagentTranscriptEntryKind::ToolCall,
                title: "Glob".into(),
                detail: Some("*.rs".into()),
                timestamp_ms: Some(20),
            }],
        });

        let after: Vec<String> = host
            .list_spans(&tid)
            .expect("after replace")
            .into_iter()
            .filter(|s| s.parent_span_id.as_deref() == Some("subagent:sa-rep"))
            .map(|s| s.name)
            .collect();
        assert_eq!(after, vec!["Glob"]);
        assert!(
            storage
                .list_execution_spans(&tid, 10)
                .expect("post-replace sqlite")
                .iter()
                .filter(|s| s.parent_span_id.as_deref() == Some("subagent:sa-rep"))
                .collect::<Vec<_>>()
                .is_empty(),
            "old persisted child span must be deleted from sqlite on replace"
        );
    }

    #[test]
    fn list_spans_preserves_multi_level_same_ms_topological_order() {
        use grein_core::port::dto::SpanKind;
        let (_storage, tid, host, _emitted) = setup_collector();
        let specs = [
            ("u-1", "turn:u-1", None, SpanKind::Turn, "Turn", SpanPhase::Running),
            ("u-1", "tool:tc-1", Some("turn:u-1"), SpanKind::Tool, "Edit", SpanPhase::Running),
            (
                "u-1",
                "perm:req-1",
                Some("tool:tc-1"),
                SpanKind::WaitPermission,
                "Permission",
                SpanPhase::WaitingPermission,
            ),
            ("z-trace", "z-turn", None, SpanKind::Turn, "Turn", SpanPhase::Running),
            ("z-trace", "m-sub", Some("z-turn"), SpanKind::Subagent, "Subagent", SpanPhase::Running),
            ("z-trace", "a-tool", Some("m-sub"), SpanKind::Tool, "Read", SpanPhase::Running),
        ];

        {
            let mut guard = host.state.lock().unwrap_or_else(|p| p.into_inner());
            let tracker = guard.entry(tid.clone()).or_default();
            for (trace, id, parent, kind, name, phase) in specs {
                let span = ThreadSpanTracker::make_span(
                    &tid,
                    trace.into(),
                    id.into(),
                    parent.map(str::to_string),
                    kind,
                    name.into(),
                    phase,
                    1_000,
                );
                tracker.spans.insert(span.span_id.clone(), span);
            }
        }

        let ordered = host.list_spans(&tid).expect("list_spans");
        let pos = |id: &str| ordered.iter().position(|s| s.span_id == id).expect(id);
        assert!(pos("turn:u-1") < pos("tool:tc-1"));
        assert!(pos("tool:tc-1") < pos("perm:req-1"));
        assert!(pos("z-turn") < pos("m-sub"));
        assert!(pos("m-sub") < pos("a-tool"));
    }
}
