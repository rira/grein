use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet, VecDeque};

use grein_core::port::dto::{
    ExecutionSpan, PermissionDecisionScope, SpanKind, SpanPhase,
    DEFAULT_MAX_TRACE_SPANS_PER_THREAD, DEFAULT_MAX_TRACE_TURNS, EXECUTION_SPAN_SCHEMA_VERSION,
};
use serde_json::Value;

use super::super::super::types::{now_epoch_ms, truncate_chars_with_ellipsis};

pub(super) const MAX_DETAIL_BYTES: usize = 16 * 1024;
pub(super) const MAX_SUMMARY_CHARS: usize = 120;
pub(super) const MAX_SUMMARY_SCAN_BYTES: usize = 512;
pub(super) const DETAIL_EMIT_THROTTLE_MS: u64 = 250;
pub(super) const MAX_ERROR_CHARS: usize = 240;

pub(super) enum StatusTransition {
    Idle,
    Error,
    Phase(String, SpanPhase),
    Ignore,
}

#[derive(Default)]
pub(super) struct PendingEffects {
    pub(super) emit: Vec<ExecutionSpan>,
    pub(super) persist: Vec<ExecutionSpan>,
    pub delete_children_of: Vec<(String, String)>,
    pub(super) prune_thread: Option<String>,
}

impl PendingEffects {
    pub(super) fn emit_only(&mut self, span: ExecutionSpan) {
        self.emit.push(span);
    }

    pub(super) fn persist_and_emit(&mut self, span: ExecutionSpan) {
        self.persist.push(span.clone());
        self.emit.push(span);
    }
}

#[derive(Default)]
pub(in crate::engine::in_process) struct ThreadSpanTracker {
    next_seq: u64,
    pub(super) active_trace_id: Option<String>,
    pub(super) active_turn_span_id: Option<String>,
    pub(super) active_phase_span_id: Option<String>,
    pub(super) pending_usage: Option<(u64, u64)>,
    pub(super) perm_to_tool_call: HashMap<String, String>,
    pub(super) pending_tool_file_paths: HashMap<String, Vec<String>>,
    pub(super) subagent_transcript_seq: HashMap<String, u64>,
    pub(super) subagent_child_next_idx: HashMap<String, u64>,
    pub(super) subagent_last_child_id: HashMap<String, String>,
    pub(super) last_detail_emit_ms: HashMap<String, u64>,
    pub(super) turn_order: VecDeque<String>,
    pub(in crate::engine::in_process) spans: HashMap<String, ExecutionSpan>,
}

impl ThreadSpanTracker {
    pub(super) fn next_seq(&mut self) -> u64 {
        self.next_seq += 1;
        self.next_seq
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::engine::in_process) fn make_span(
        thread_id: &str,
        trace_id: String,
        span_id: String,
        parent_span_id: Option<String>,
        kind: SpanKind,
        name: String,
        phase: SpanPhase,
        started_at_ms: u64,
    ) -> ExecutionSpan {
        ExecutionSpan {
            schema_version: EXECUTION_SPAN_SCHEMA_VERSION.to_string(),
            trace_id,
            span_id,
            parent_span_id,
            thread_id: thread_id.to_string(),
            kind,
            name,
            phase,
            started_at_ms,
            ended_at_ms: None,
            input_tokens: None,
            output_tokens: None,
            summary: None,
            detail: None,
            file_paths: Vec::new(),
            exit_code: None,
            error: None,
        }
    }

    pub(super) fn close_span(
        &mut self,
        span_id: &str,
        phase: SpanPhase,
        ended_ms: u64,
        error: Option<String>,
        fx: &mut PendingEffects,
    ) {
        if let Some(span) = self.spans.get_mut(span_id) {
            if !span.phase.is_terminal() {
                span.phase = phase;
                span.ended_at_ms = Some(ended_ms.max(span.started_at_ms));
                if error.is_some() && span.error.is_none() {
                    span.error = error;
                }
                self.last_detail_emit_ms.remove(span_id);
                fx.persist_and_emit(span.clone());
            }
        }
    }

    pub(super) fn close_active_phase(
        &mut self,
        phase: SpanPhase,
        now: u64,
        fx: &mut PendingEffects,
    ) {
        if let Some(phase_id) = self.active_phase_span_id.take() {
            self.close_span(&phase_id, phase, now, None, fx);
        }
    }

    pub(super) fn has_active_tool_or_wait(&self) -> bool {
        self.spans.values().any(|s| {
            !s.phase.is_terminal() && matches!(s.kind, SpanKind::Tool | SpanKind::WaitPermission)
        })
    }

    pub(super) fn ensure_active_turn(
        &mut self,
        thread_id: &str,
        now: u64,
        fx: &mut PendingEffects,
    ) -> String {
        if let Some(trace_id) = &self.active_trace_id {
            return trace_id.clone();
        }
        let seq = self.next_seq();
        let trace_id = format!("unsolicited-{now}-{seq}");
        self.open_turn(thread_id, trace_id.clone(), None, now, fx);
        trace_id
    }

    pub(super) fn open_turn(
        &mut self,
        thread_id: &str,
        trace_id: String,
        summary: Option<String>,
        now: u64,
        fx: &mut PendingEffects,
    ) {
        let persisted_before = fx.persist.len();
        self.close_all_open(SpanPhase::Completed, None, now, fx);
        self.perm_to_tool_call.clear();
        self.pending_usage = None;

        let span_id = format!("turn:{trace_id}");
        let mut span = Self::make_span(
            thread_id,
            trace_id.clone(),
            span_id.clone(),
            None,
            SpanKind::Turn,
            "Turn".into(),
            SpanPhase::Running,
            now,
        );
        span.summary = summary;
        self.active_trace_id = Some(trace_id.clone());
        self.active_turn_span_id = Some(span_id.clone());
        if !self.turn_order.contains(&trace_id) {
            self.turn_order.push_back(trace_id);
        }
        self.spans.insert(span_id, span.clone());
        fx.emit_only(span);

        if fx.persist.len() > persisted_before
            || self.turn_order.len() > DEFAULT_MAX_TRACE_TURNS
            || self.spans.len() > DEFAULT_MAX_TRACE_SPANS_PER_THREAD
        {
            self.trim_in_memory_turns();
            fx.prune_thread = Some(thread_id.to_string());
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn transition_phase(
        &mut self,
        thread_id: &str,
        name: String,
        phase: SpanPhase,
        summary: Option<String>,
        detail: Option<String>,
        now: u64,
        fx: &mut PendingEffects,
    ) {
        if let Some(cur) = self
            .active_phase_span_id
            .as_ref()
            .and_then(|id| self.spans.get(id))
        {
            if !cur.phase.is_terminal() && cur.name == name && cur.phase == phase {
                return;
            }
        }
        self.close_active_phase(SpanPhase::Completed, now, fx);
        let trace_id = self.ensure_active_turn(thread_id, now, fx);
        let span_id = format!("phase:{trace_id}:{}", self.next_seq());
        let mut span = Self::make_span(
            thread_id,
            trace_id,
            span_id.clone(),
            self.active_turn_span_id.clone(),
            SpanKind::Phase,
            name,
            phase,
            now,
        );
        span.summary = summary;
        span.detail = detail;
        self.active_phase_span_id = Some(span_id.clone());
        self.last_detail_emit_ms.insert(span_id.clone(), now);
        self.spans.insert(span_id, span.clone());
        fx.emit_only(span);

        if let Some(turn_id) = self.active_turn_span_id.clone() {
            if let Some(turn) = self.spans.get_mut(&turn_id) {
                if !turn.phase.is_terminal() && turn.phase != phase {
                    turn.phase = phase;
                    fx.emit_only(turn.clone());
                }
            }
        }
    }

    pub(super) fn close_all_open(
        &mut self,
        terminal_phase: SpanPhase,
        error: Option<String>,
        now: u64,
        fx: &mut PendingEffects,
    ) {
        self.active_phase_span_id = None;
        let open_ids: Vec<String> = self
            .spans
            .values()
            .filter(|s| !s.phase.is_terminal() && s.kind != SpanKind::Turn)
            .map(|s| s.span_id.clone())
            .collect();
        for sid in open_ids {
            let phase_for_child = match self.spans.get(&sid).map(|s| s.kind) {
                Some(SpanKind::Phase) if terminal_phase == SpanPhase::Completed => {
                    SpanPhase::Completed
                }
                _ => terminal_phase,
            };
            let child_err = (phase_for_child == SpanPhase::Failed)
                .then(|| error.clone())
                .flatten();
            self.close_span(&sid, phase_for_child, now, child_err, fx);
        }

        if let Some(turn_id) = self.active_turn_span_id.take() {
            if let Some(turn) = self.spans.get_mut(&turn_id) {
                if let Some((inp, out)) = self.pending_usage.take() {
                    turn.input_tokens = Some(inp);
                    turn.output_tokens = Some(out);
                }
                if !turn.phase.is_terminal() {
                    turn.phase = terminal_phase;
                    turn.ended_at_ms = Some(now.max(turn.started_at_ms));
                    if terminal_phase == SpanPhase::Failed && turn.error.is_none() {
                        turn.error = error;
                    }
                    fx.persist_and_emit(turn.clone());
                }
            }
        }
        self.active_trace_id = None;
        self.pending_usage = None;
        self.perm_to_tool_call.clear();
        self.pending_tool_file_paths.clear();
        self.last_detail_emit_ms.clear();
    }

    pub(super) fn trim_in_memory_turns(&mut self) {
        if self.turn_order.len() > DEFAULT_MAX_TRACE_TURNS
            || self.spans.len() > DEFAULT_MAX_TRACE_SPANS_PER_THREAD
        {
            let mut trace_counts: HashMap<String, usize> = HashMap::new();
            for span in self.spans.values() {
                *trace_counts.entry(span.trace_id.clone()).or_insert(0) += 1;
            }
            let mut remaining_spans = self.spans.len();
            let mut dropped: HashSet<String> = HashSet::new();
            while self.turn_order.len() > DEFAULT_MAX_TRACE_TURNS
                || (remaining_spans > DEFAULT_MAX_TRACE_SPANS_PER_THREAD
                    && self.turn_order.len() > 1)
            {
                let Some(trace_id) = self.turn_order.pop_front() else {
                    break;
                };
                remaining_spans =
                    remaining_spans.saturating_sub(trace_counts.remove(&trace_id).unwrap_or(0));
                dropped.insert(trace_id);
            }
            if !dropped.is_empty() {
                let mut dropped_subagents = Vec::new();
                self.spans.retain(|_, span| {
                    let keep = !dropped.contains(&span.trace_id);
                    if !keep && span.kind == SpanKind::Subagent {
                        if let Some(id) = span.span_id.strip_prefix("subagent:") {
                            dropped_subagents.push(id.to_string());
                        }
                    }
                    keep
                });
                for sid in dropped_subagents {
                    self.subagent_transcript_seq.remove(&sid);
                    self.subagent_child_next_idx.remove(&sid);
                    self.subagent_last_child_id.remove(&sid);
                }
                self.last_detail_emit_ms
                    .retain(|id, _| self.spans.contains_key(id));
            }
        }

        if self.spans.len() > DEFAULT_MAX_TRACE_SPANS_PER_THREAD {
            let mut child_counts: HashMap<String, usize> = HashMap::new();
            for span in self.spans.values() {
                if let Some(parent_id) = &span.parent_span_id {
                    *child_counts.entry(parent_id.clone()).or_insert(0) += 1;
                }
            }
            let mut heap: BinaryHeap<Reverse<(u64, String)>> = self
                .spans
                .values()
                .filter(|s| s.phase.is_terminal() && !child_counts.contains_key(&s.span_id))
                .map(|s| Reverse((s.started_at_ms, s.span_id.clone())))
                .collect();
            while self.spans.len() > DEFAULT_MAX_TRACE_SPANS_PER_THREAD {
                let Some(Reverse((_, span_id))) = heap.pop() else {
                    break;
                };
                if let Some(removed) = self.spans.remove(&span_id) {
                    self.last_detail_emit_ms.remove(&span_id);
                    if let Some(parent_id) = removed.parent_span_id {
                        if let Some(cnt) = child_counts.get_mut(&parent_id) {
                            *cnt -= 1;
                            if *cnt == 0 {
                                child_counts.remove(&parent_id);
                                if let Some(parent) = self.spans.get(&parent_id) {
                                    if parent.phase.is_terminal() {
                                        heap.push(Reverse((
                                            parent.started_at_ms,
                                            parent.span_id.clone(),
                                        )));
                                    }
                                }
                            }
                        }
                    }
                }
            }
            self.subagent_last_child_id
                .retain(|_, cid| self.spans.contains_key(cid));
        }
    }

    pub(super) fn find_open_tool_span_id(
        &self,
        tool_call_id: Option<&str>,
        tool_name: &str,
    ) -> Option<String> {
        if let Some(tc_id) = tool_call_id.map(str::trim).filter(|s| !s.is_empty()) {
            let candidate = format!("tool:{tc_id}");
            if let Some(span) = self.spans.get(&candidate) {
                return (!span.phase.is_terminal()).then_some(candidate);
            }
        }
        self.spans
            .values()
            .filter(|s| s.kind == SpanKind::Tool && !s.phase.is_terminal() && s.name == tool_name)
            .max_by_key(|s| s.started_at_ms)
            .map(|s| s.span_id.clone())
    }

    pub(super) fn close_subagent_children(
        &mut self,
        parent_span_id: &str,
        only_phases: bool,
        phase: SpanPhase,
        now: u64,
        fx: &mut PendingEffects,
    ) {
        let open_ids: Vec<String> = self
            .spans
            .values()
            .filter(|s| {
                !s.phase.is_terminal()
                    && s.parent_span_id.as_deref() == Some(parent_span_id)
                    && (!only_phases || s.kind == SpanKind::Phase)
            })
            .map(|s| s.span_id.clone())
            .collect();
        for sid in open_ids {
            self.close_span(&sid, phase, now, None, fx);
        }
    }

    pub(super) fn next_subagent_child_id(&mut self, subagent_id: &str) -> String {
        let idx = *self
            .subagent_child_next_idx
            .entry(subagent_id.to_string())
            .and_modify(|v| *v += 1)
            .or_insert(0);
        format!("subchild:{subagent_id}:{idx}")
    }

    pub(super) fn on_thought_chunk(
        &mut self,
        thread_id: &str,
        content: &str,
        now: u64,
        fx: &mut PendingEffects,
    ) {
        if let Some(span_id) = self.active_phase_span_id.clone() {
            if let Some(cur) = self.spans.get_mut(&span_id) {
                if !cur.phase.is_terminal() && cur.phase == SpanPhase::Thinking {
                    let mut combined = cur.detail.take().unwrap_or_default();
                    let already_saturated = combined.len() >= MAX_DETAIL_BYTES
                        || (combined.len() >= MAX_DETAIL_BYTES.saturating_sub(6)
                            && combined.ends_with("..."));
                    let was_updated = if !already_saturated {
                        combined.push_str(content);
                        let bounded = truncate_bytes_utf8(&combined, MAX_DETAIL_BYTES);
                        cur.summary = concise_summary(&bounded);
                        cur.detail = (!bounded.is_empty()).then_some(bounded);
                        true
                    } else {
                        cur.detail = Some(combined);
                        false
                    };
                    if was_updated {
                        let should_emit =
                            self.last_detail_emit_ms.get(&span_id).is_none_or(|&last| {
                                now.saturating_sub(last) >= DETAIL_EMIT_THROTTLE_MS
                            });
                        if should_emit {
                            self.last_detail_emit_ms.insert(span_id, now);
                            fx.emit_only(cur.clone());
                        }
                    }
                    return;
                }
            }
        }
        let detail =
            (!content.trim().is_empty()).then(|| truncate_bytes_utf8(content, MAX_DETAIL_BYTES));
        self.transition_phase(
            thread_id,
            "Thinking".into(),
            SpanPhase::Thinking,
            concise_summary(content),
            detail,
            now,
            fx,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn on_tool_invoked(
        &mut self,
        thread_id: &str,
        tool_name: &str,
        tool_call_id: Option<&str>,
        summary: Option<&str>,
        started_at_ms: Option<u64>,
        now: u64,
        fx: &mut PendingEffects,
    ) {
        let tc_id = tool_call_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("anon-{}", self.next_seq()));
        if self.spans.contains_key(&format!("subagent:{tc_id}")) {
            self.pending_tool_file_paths.remove(&tc_id);
            return;
        }
        self.close_active_phase(SpanPhase::Completed, now, fx);
        let trace_id = self.ensure_active_turn(thread_id, now, fx);
        let span_id = format!("tool:{tc_id}");
        let mut span = Self::make_span(
            thread_id,
            trace_id,
            span_id.clone(),
            self.active_turn_span_id.clone(),
            SpanKind::Tool,
            tool_name.to_string(),
            SpanPhase::Running,
            started_at_ms.unwrap_or(now),
        );
        span.summary = summary.and_then(concise_summary);
        span.file_paths = self
            .pending_tool_file_paths
            .remove(&tc_id)
            .unwrap_or_default();
        self.spans.insert(span_id, span.clone());
        fx.emit_only(span);
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn on_tool_result(
        &mut self,
        tool_name: &str,
        output: &str,
        tool_call_id: Option<&str>,
        is_error: bool,
        completed_at_ms: Option<u64>,
        now: u64,
        fx: &mut PendingEffects,
    ) {
        if tool_call_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .is_some_and(|id| self.spans.contains_key(&format!("subagent:{id}")))
        {
            return;
        }
        let Some(span_id) = self.find_open_tool_span_id(tool_call_id, tool_name) else {
            return;
        };
        if let Some(span) = self.spans.get_mut(&span_id) {
            span.phase = if is_error {
                SpanPhase::Failed
            } else {
                SpanPhase::Completed
            };
            span.ended_at_ms = Some(completed_at_ms.unwrap_or(now).max(span.started_at_ms));
            if !output.trim().is_empty() {
                span.detail = Some(truncate_bytes_utf8(output, MAX_DETAIL_BYTES));
            }
            if is_error {
                span.error = Some(if output.trim().is_empty() {
                    "tool failed".into()
                } else {
                    truncate_chars_with_ellipsis(output.trim(), MAX_ERROR_CHARS)
                });
            }
            fx.persist_and_emit(span.clone());
        }
    }

    pub(super) fn on_permission_requested(
        &mut self,
        thread_id: &str,
        request_id: &str,
        description: &str,
        tool_name: Option<&str>,
        now: u64,
        fx: &mut PendingEffects,
    ) {
        let trace_id = self.ensure_active_turn(thread_id, now, fx);
        let parent_span_id = self
            .perm_to_tool_call
            .get(request_id)
            .and_then(|tc_id| {
                [format!("tool:{tc_id}"), format!("subagent:{tc_id}")]
                    .into_iter()
                    .find(|cand| self.spans.contains_key(cand))
            })
            .or_else(|| self.active_turn_span_id.clone());

        let span_id = format!("perm:{request_id}");
        let name = tool_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Permission")
            .to_string();
        let mut span = Self::make_span(
            thread_id,
            trace_id,
            span_id.clone(),
            parent_span_id,
            SpanKind::WaitPermission,
            name,
            SpanPhase::WaitingPermission,
            now,
        );
        span.summary = concise_summary(description);
        self.spans.insert(span_id, span.clone());
        fx.emit_only(span);
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn on_shell_output(
        &mut self,
        thread_id: &str,
        command: &str,
        stdout: &str,
        stderr: &str,
        exit_code: i32,
        now: u64,
        fx: &mut PendingEffects,
    ) {
        let has_active_turn = self.active_trace_id.is_some();
        let trace_id = self
            .active_trace_id
            .clone()
            .unwrap_or_else(|| format!("shell-{now}-{}", self.next_seq()));
        let span_id = format!("shell:{trace_id}:{}", self.next_seq());
        let name = if command.trim().is_empty() {
            "Shell".into()
        } else {
            truncate_chars_with_ellipsis(command.trim(), 80)
        };
        let phase = if exit_code == 0 {
            SpanPhase::Completed
        } else {
            SpanPhase::Failed
        };
        let mut span = Self::make_span(
            thread_id,
            trace_id.clone(),
            span_id.clone(),
            self.active_turn_span_id.clone(),
            SpanKind::Shell,
            name,
            phase,
            now,
        );
        span.ended_at_ms = Some(now);
        span.exit_code = Some(exit_code);
        span.summary = concise_summary(command);
        let detail = [stdout.trim_end(), stderr.trim_end()]
            .into_iter()
            .filter(|s| !s.trim().is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        if !detail.is_empty() {
            span.detail = Some(truncate_bytes_utf8(&detail, MAX_DETAIL_BYTES));
        }
        if exit_code != 0 {
            span.error = Some(format!("exit code {exit_code}"));
        }
        if !has_active_turn && !self.turn_order.contains(&trace_id) {
            self.turn_order.push_back(trace_id);
            self.trim_in_memory_turns();
            fx.prune_thread = Some(thread_id.to_string());
        }
        self.spans.insert(span_id, span.clone());
        fx.persist_and_emit(span);
    }

    pub(super) fn on_stream_closed_now(&mut self, thread_id: &str, fx: &mut PendingEffects) {
        let now = now_epoch_ms();
        if self.spans.values().any(|s| !s.phase.is_terminal()) {
            self.close_all_open(SpanPhase::Failed, Some("ACP stream closed".into()), now, fx);
            self.trim_in_memory_turns();
            if !fx.persist.is_empty() {
                fx.prune_thread = Some(thread_id.to_string());
            }
        }
    }
}

pub(super) fn classify_status(status: &str) -> StatusTransition {
    match status.trim().to_ascii_lowercase().as_str() {
        "" => StatusTransition::Ignore,
        "idle" => StatusTransition::Idle,
        "error" => StatusTransition::Error,
        "connecting" => StatusTransition::Phase("Connecting".into(), SpanPhase::Connecting),
        "waiting" => StatusTransition::Phase("WaitingForModel".into(), SpanPhase::Running),
        "streaming" => StatusTransition::Phase("Streaming".into(), SpanPhase::Streaming),
        "permission_required" => {
            StatusTransition::Phase("WaitingPermission".into(), SpanPhase::WaitingPermission)
        }
        "cancelling" => StatusTransition::Phase("Cancelling".into(), SpanPhase::Cancelling),
        other => StatusTransition::Phase(other.to_string(), SpanPhase::Running),
    }
}

pub(super) fn format_scope_label(scope: PermissionDecisionScope) -> &'static str {
    match scope {
        PermissionDecisionScope::Once => "once",
        PermissionDecisionScope::Always => "always",
        PermissionDecisionScope::Thread => "thread",
        PermissionDecisionScope::Session => "session",
        PermissionDecisionScope::Deny => "deny",
    }
}

pub(super) fn utf8_prefix_slice(raw: &str, max_bytes: usize) -> &str {
    if raw.len() <= max_bytes {
        return raw;
    }
    let mut end = max_bytes;
    while end > 0 && !raw.is_char_boundary(end) {
        end -= 1;
    }
    &raw[..end]
}

pub(super) fn concise_summary(raw: &str) -> Option<String> {
    let prefix = utf8_prefix_slice(raw.trim_start(), MAX_SUMMARY_SCAN_BYTES);
    let single = prefix.split_whitespace().collect::<Vec<_>>().join(" ");
    (!single.is_empty()).then(|| truncate_chars_with_ellipsis(&single, MAX_SUMMARY_CHARS))
}

pub(super) fn truncate_bytes_utf8(raw: &str, max_bytes: usize) -> String {
    if raw.len() <= max_bytes {
        return raw.to_string();
    }
    let budget = max_bytes.saturating_sub(3);
    let mut end = budget.min(raw.len());
    while end > 0 && !raw.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}...", &raw[..end])
}

pub(super) fn extract_file_paths(raw_input: Option<&Value>, args: &Value) -> Vec<String> {
    const PATH_KEYS: &[&str] = &["Path", "path", "file_path", "TargetFile", "SearchPath"];
    let mut out = Vec::new();
    for src in [raw_input.filter(|v| !v.is_null()), Some(args)]
        .into_iter()
        .flatten()
    {
        for key in PATH_KEYS {
            if let Some(p) = src
                .get(*key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if !out.iter().any(|existing| existing == p) {
                    out.push(p.to_string());
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_turn_trims_to_max_turns_and_requests_prune() {
        let mut tracker = ThreadSpanTracker::default();
        let mut fx = PendingEffects::default();
        for idx in 0..(DEFAULT_MAX_TRACE_TURNS + 3) {
            tracker.open_turn("t-1", format!("u-{idx}"), None, idx as u64, &mut fx);
        }

        assert_eq!(tracker.turn_order.len(), DEFAULT_MAX_TRACE_TURNS);
        assert!(!tracker.spans.contains_key("turn:u-0"));
        assert!(!tracker.spans.contains_key("turn:u-1"));
        assert!(!tracker.spans.contains_key("turn:u-2"));
        assert!(tracker.spans.contains_key("turn:u-3"));
        assert!(tracker
            .spans
            .contains_key(&format!("turn:u-{}", DEFAULT_MAX_TRACE_TURNS + 2)));
        assert_eq!(fx.prune_thread.as_deref(), Some("t-1"));
    }

    #[test]
    fn trim_in_memory_turns_enforces_max_spans_per_thread() {
        let mut tracker = ThreadSpanTracker::default();
        let mut fx = PendingEffects::default();
        tracker.open_turn("t-1", "u-1".into(), None, 1, &mut fx);
        for i in 0..3_000 {
            let mut s = ThreadSpanTracker::make_span(
                "t-1",
                "u-1".into(),
                format!("tool:old-{i}"),
                Some("turn:u-1".into()),
                SpanKind::Tool,
                "Read".into(),
                SpanPhase::Completed,
                10 + i as u64,
            );
            s.ended_at_ms = Some(11 + i as u64);
            tracker.spans.insert(s.span_id.clone(), s);
        }

        tracker.open_turn("t-1", "u-2".into(), None, 4_000, &mut fx);
        for i in 0..2_500 {
            let mut s = ThreadSpanTracker::make_span(
                "t-1",
                "u-2".into(),
                format!("tool:new-{i}"),
                Some("turn:u-2".into()),
                SpanKind::Tool,
                "Read".into(),
                SpanPhase::Completed,
                4_010 + i as u64,
            );
            s.ended_at_ms = Some(4_011 + i as u64);
            tracker.spans.insert(s.span_id.clone(), s);
        }

        tracker.trim_in_memory_turns();
        assert_eq!(tracker.turn_order.len(), 1);
        assert!(!tracker.spans.contains_key("turn:u-1"));
        assert!(tracker.spans.len() <= DEFAULT_MAX_TRACE_SPANS_PER_THREAD);

        // Single-turn overflow must evict oldest terminal leaf spans down to the cap.
        for i in 2_500..(DEFAULT_MAX_TRACE_SPANS_PER_THREAD + 40) {
            let mut s = ThreadSpanTracker::make_span(
                "t-1",
                "u-2".into(),
                format!("tool:new-{i}"),
                Some("turn:u-2".into()),
                SpanKind::Tool,
                "Read".into(),
                SpanPhase::Completed,
                4_010 + i as u64,
            );
            s.ended_at_ms = Some(4_011 + i as u64);
            tracker.spans.insert(s.span_id.clone(), s);
        }
        assert!(tracker.spans.len() > DEFAULT_MAX_TRACE_SPANS_PER_THREAD);

        tracker.trim_in_memory_turns();
        assert_eq!(tracker.spans.len(), DEFAULT_MAX_TRACE_SPANS_PER_THREAD);
        assert!(tracker.spans.contains_key("turn:u-2"));
        assert!(!tracker.spans.contains_key("tool:new-0"));
    }

    #[test]
    fn find_open_tool_span_id_skips_terminal_spans() {
        let mut tracker = ThreadSpanTracker::default();
        let mut closed = ThreadSpanTracker::make_span(
            "t-1",
            "u-1".into(),
            "tool:tc-1".into(),
            Some("turn:u-1".into()),
            SpanKind::Tool,
            "Bash".into(),
            SpanPhase::Completed,
            10,
        );
        closed.ended_at_ms = Some(20);
        tracker.spans.insert(closed.span_id.clone(), closed);

        let open = ThreadSpanTracker::make_span(
            "t-1",
            "u-1".into(),
            "tool:tc-2".into(),
            Some("turn:u-1".into()),
            SpanKind::Tool,
            "Bash".into(),
            SpanPhase::Running,
            30,
        );
        tracker.spans.insert(open.span_id.clone(), open);

        assert_eq!(tracker.find_open_tool_span_id(Some("tc-1"), "Bash"), None);
        assert_eq!(
            tracker
                .find_open_tool_span_id(Some("tc-2"), "Bash")
                .as_deref(),
            Some("tool:tc-2")
        );
        assert_eq!(
            tracker.find_open_tool_span_id(None, "Bash").as_deref(),
            Some("tool:tc-2")
        );
    }

    #[test]
    fn on_thought_chunk_emits_initial_detail() {
        let mut tracker = ThreadSpanTracker::default();
        let mut fx = PendingEffects::default();
        tracker.open_turn("t-1", "u-1".into(), None, 10, &mut fx);
        fx.emit.clear();

        tracker.on_thought_chunk("t-1", "first thought", 20, &mut fx);

        let thinking = fx
            .emit
            .iter()
            .find(|s| s.kind == SpanKind::Phase && s.phase == SpanPhase::Thinking)
            .expect("thinking span emitted");
        assert_eq!(thinking.detail.as_deref(), Some("first thought"));
        assert_eq!(thinking.summary.as_deref(), Some("first thought"));
    }

    #[test]
    fn on_thought_chunk_throttles_intermediate_emits_and_preserves_detail_on_close() {
        let mut tracker = ThreadSpanTracker::default();
        let mut fx = PendingEffects::default();
        tracker.open_turn("t-1", "u-1".into(), None, 10, &mut fx);
        fx.emit.clear();
        fx.persist.clear();

        tracker.on_thought_chunk("t-1", "part1 ", 100, &mut fx);
        let phase_id = tracker.active_phase_span_id.clone().expect("active phase");
        let phase_emits = |fx: &PendingEffects| -> usize {
            fx.emit.iter().filter(|s| s.span_id == phase_id).count()
        };
        assert_eq!(phase_emits(&fx), 1);
        tracker.on_thought_chunk("t-1", "part2 ", 150, &mut fx);
        tracker.on_thought_chunk("t-1", "part3 ", 349, &mut fx);
        assert_eq!(phase_emits(&fx), 1);

        tracker.on_thought_chunk("t-1", "part4 ", 350, &mut fx);
        let emits: Vec<&ExecutionSpan> = fx.emit.iter().filter(|s| s.span_id == phase_id).collect();
        assert_eq!(emits.len(), 2);
        assert_eq!(emits[1].detail.as_deref(), Some("part1 part2 part3 part4 "));

        tracker.on_thought_chunk("t-1", "part5", 400, &mut fx);
        assert_eq!(phase_emits(&fx), 2);

        tracker.close_active_phase(SpanPhase::Completed, 420, &mut fx);
        let emits: Vec<&ExecutionSpan> = fx.emit.iter().filter(|s| s.span_id == phase_id).collect();
        assert_eq!(emits.len(), 3);
        assert_eq!(emits[2].phase, SpanPhase::Completed);
        assert_eq!(
            emits[2].detail.as_deref(),
            Some("part1 part2 part3 part4 part5")
        );
        assert_eq!(
            fx.persist
                .iter()
                .find(|s| s.span_id == phase_id)
                .and_then(|s| s.detail.as_deref()),
            Some("part1 part2 part3 part4 part5")
        );
        assert!(tracker.last_detail_emit_ms.is_empty());
    }

    #[test]
    fn concise_summary_slices_long_multibyte_utf8_prefix_cleanly() {
        let mut mid_boundary = "a".repeat(MAX_SUMMARY_SCAN_BYTES - 1);
        mid_boundary.push('é');
        mid_boundary.push_str("tail");
        assert_eq!(
            utf8_prefix_slice(&mid_boundary, MAX_SUMMARY_SCAN_BYTES).len(),
            MAX_SUMMARY_SCAN_BYTES - 1
        );
        assert!(
            concise_summary(&mid_boundary).is_some_and(|s| s.chars().count() <= MAX_SUMMARY_CHARS)
        );

        let emojis = "😀".repeat(200);
        assert!(utf8_prefix_slice(&emojis, MAX_SUMMARY_SCAN_BYTES).len() <= MAX_SUMMARY_SCAN_BYTES);
        assert_eq!(
            concise_summary(&emojis).map(|s| s.chars().count()),
            Some(MAX_SUMMARY_CHARS)
        );
    }
}
