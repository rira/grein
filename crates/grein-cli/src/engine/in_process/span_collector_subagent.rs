use grein_core::port::dto::{
    SpanKind, SpanPhase, SubagentSnapshot, SubagentStatus, SubagentTranscriptEntry,
    SubagentTranscriptEntryKind,
};

use super::super::super::types::truncate_chars_with_ellipsis;
use super::tracker::{
    concise_summary, truncate_bytes_utf8, PendingEffects, ThreadSpanTracker, MAX_DETAIL_BYTES,
    MAX_ERROR_CHARS,
};
use super::SpanCollectorHost;

fn map_subagent_status(status: SubagentStatus) -> SpanPhase {
    match status {
        SubagentStatus::Running => SpanPhase::Running,
        SubagentStatus::Completed => SpanPhase::Completed,
        SubagentStatus::Failed => SpanPhase::Failed,
    }
}

impl SpanCollectorHost {
    pub(super) fn handle_subagent_updated(
        tracker: &mut ThreadSpanTracker,
        thread_id: &str,
        snapshot: &SubagentSnapshot,
        now: u64,
        fx: &mut PendingEffects,
    ) {
        let removed_tool = tracker.spans.remove(&format!("tool:{}", snapshot.id));
        let span_id = format!("subagent:{}", snapshot.id);
        let phase = map_subagent_status(snapshot.status);
        let name = if !snapshot.role.trim().is_empty() {
            snapshot.role.clone()
        } else {
            snapshot
                .model
                .clone()
                .unwrap_or_else(|| snapshot.id.clone())
        };
        let err_msg = (phase == SpanPhase::Failed).then(|| {
            snapshot
                .activity
                .as_deref()
                .map(|a| truncate_chars_with_ellipsis(a, MAX_ERROR_CHARS))
                .unwrap_or_else(|| "subagent failed".into())
        });

        if let Some(existing) = tracker.spans.get_mut(&span_id) {
            existing.name = name;
            existing.phase = phase;
            existing.summary = snapshot.activity.clone();
            existing.detail = snapshot
                .activity
                .as_deref()
                .map(|a| truncate_bytes_utf8(a, MAX_DETAIL_BYTES));
            if phase.is_terminal() {
                existing.ended_at_ms = Some(now.max(existing.started_at_ms));
                if existing.error.is_none() {
                    existing.error = err_msg;
                }
                let updated = existing.clone();
                tracker.close_subagent_children(&span_id, false, phase, now, fx);
                fx.persist_and_emit(updated);
            } else {
                fx.emit_only(existing.clone());
            }
            return;
        }

        let (trace_id, parent_span_id) = match removed_tool {
            Some(tool_span) => (tool_span.trace_id, tool_span.parent_span_id),
            None => (
                tracker.ensure_active_turn(thread_id, now, fx),
                tracker.active_turn_span_id.clone(),
            ),
        };
        let mut span = ThreadSpanTracker::make_span(
            thread_id,
            trace_id,
            span_id.clone(),
            parent_span_id,
            SpanKind::Subagent,
            name,
            phase,
            snapshot.started_at_ms,
        );
        span.summary = snapshot.activity.clone();
        span.detail = snapshot
            .activity
            .as_deref()
            .map(|a| truncate_bytes_utf8(a, MAX_DETAIL_BYTES));
        if phase.is_terminal() {
            span.ended_at_ms = Some(now.max(span.started_at_ms));
            span.error = err_msg;
            tracker.spans.insert(span_id, span.clone());
            fx.persist_and_emit(span);
        } else {
            tracker.spans.insert(span_id, span.clone());
            fx.emit_only(span);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn handle_subagent_transcript(
        tracker: &mut ThreadSpanTracker,
        thread_id: &str,
        subagent_id: &str,
        seq: u64,
        entries: &[SubagentTranscriptEntry],
        replace: bool,
        now: u64,
        fx: &mut PendingEffects,
    ) {
        if let Some(&prev_seq) = tracker.subagent_transcript_seq.get(subagent_id) {
            if (!replace && seq <= prev_seq) || (replace && seq < prev_seq) {
                return;
            }
        }
        tracker
            .subagent_transcript_seq
            .insert(subagent_id.to_string(), seq);

        let subagent_span_id = format!("subagent:{subagent_id}");
        let (trace_id, subagent_terminal) = match tracker.spans.get(&subagent_span_id) {
            Some(sa) => (sa.trace_id.clone(), sa.phase.is_terminal()),
            None => {
                let tid = tracker.ensure_active_turn(thread_id, now, fx);
                let sa = ThreadSpanTracker::make_span(
                    thread_id,
                    tid.clone(),
                    subagent_span_id.clone(),
                    tracker.active_turn_span_id.clone(),
                    SpanKind::Subagent,
                    subagent_id.into(),
                    SpanPhase::Running,
                    now,
                );
                tracker.spans.insert(subagent_span_id.clone(), sa.clone());
                fx.emit_only(sa);
                (tid, false)
            }
        };

        if replace {
            tracker
                .spans
                .retain(|_, s| s.parent_span_id.as_deref() != Some(&subagent_span_id));
            tracker.subagent_child_next_idx.remove(subagent_id);
            tracker.subagent_last_child_id.remove(subagent_id);
        }

        for entry in entries {
            let ts = entry.timestamp_ms.unwrap_or(now);
            if Self::try_update_prev_subagent_tool(tracker, subagent_id, entry, ts, fx)
                || Self::try_extend_subagent_phase(tracker, subagent_id, entry, fx)
            {
                continue;
            }
            tracker.close_subagent_children(&subagent_span_id, true, SpanPhase::Completed, ts, fx);
            let (kind, name, mut phase, error) = match entry.kind {
                SubagentTranscriptEntryKind::ToolCall => {
                    (SpanKind::Tool, entry.title.clone(), SpanPhase::Running, None)
                }
                SubagentTranscriptEntryKind::Error => (
                    SpanKind::Phase,
                    entry.title.clone(),
                    SpanPhase::Failed,
                    Some(
                        entry
                            .detail
                            .as_deref()
                            .map(|d| truncate_chars_with_ellipsis(d, MAX_ERROR_CHARS))
                            .unwrap_or_else(|| entry.title.clone()),
                    ),
                ),
                SubagentTranscriptEntryKind::Thought => {
                    (SpanKind::Phase, "Thinking".into(), SpanPhase::Thinking, None)
                }
                SubagentTranscriptEntryKind::Message if entry.title == "Result" => {
                    (SpanKind::Phase, "Result".into(), SpanPhase::Completed, None)
                }
                SubagentTranscriptEntryKind::Message => {
                    (SpanKind::Phase, "Streaming".into(), SpanPhase::Streaming, None)
                }
                SubagentTranscriptEntryKind::Status => {
                    let p = if entry.title == "Completed" {
                        SpanPhase::Completed
                    } else if entry.title == "Failed" {
                        SpanPhase::Failed
                    } else {
                        SpanPhase::Running
                    };
                    (SpanKind::Phase, entry.title.clone(), p, None)
                }
            };
            if subagent_terminal && !phase.is_terminal() {
                phase = SpanPhase::Completed;
            }
            let sid = tracker.next_subagent_child_id(subagent_id);
            let mut span = ThreadSpanTracker::make_span(
                thread_id,
                trace_id.clone(),
                sid.clone(),
                Some(subagent_span_id.clone()),
                kind,
                name,
                phase,
                ts,
            );
            span.summary = entry.detail.as_deref().and_then(concise_summary);
            span.detail = entry
                .detail
                .as_deref()
                .map(|d| truncate_bytes_utf8(d, MAX_DETAIL_BYTES));
            span.error = error;
            if phase.is_terminal() {
                span.ended_at_ms = Some(ts);
                fx.persist_and_emit(span.clone());
            } else {
                fx.emit_only(span.clone());
            }
            tracker
                .subagent_last_child_id
                .insert(subagent_id.to_string(), sid.clone());
            tracker.spans.insert(sid, span);
        }
    }

    fn try_update_prev_subagent_tool(
        tracker: &mut ThreadSpanTracker,
        subagent_id: &str,
        entry: &SubagentTranscriptEntry,
        ts: u64,
        fx: &mut PendingEffects,
    ) -> bool {
        let (base, next_phase) = match entry.kind {
            SubagentTranscriptEntryKind::ToolCall => match entry.title.strip_suffix(" result") {
                Some(b) => (b, SpanPhase::Completed),
                None => return false,
            },
            SubagentTranscriptEntryKind::Error => match entry.title.strip_suffix(" failed") {
                Some(b) => (b, SpanPhase::Failed),
                None => return false,
            },
            _ => return false,
        };
        let Some(prev) = tracker
            .subagent_last_child_id
            .get(subagent_id)
            .cloned()
            .and_then(|id| tracker.spans.get_mut(&id))
        else {
            return false;
        };
        if prev.kind != SpanKind::Tool || prev.name != base {
            return false;
        }
        prev.phase = next_phase;
        prev.ended_at_ms = Some(ts.max(prev.started_at_ms));
        if let Some(d) = entry.detail.as_deref() {
            prev.detail = Some(truncate_bytes_utf8(d, MAX_DETAIL_BYTES));
            if next_phase == SpanPhase::Failed {
                prev.error = Some(truncate_chars_with_ellipsis(d, MAX_ERROR_CHARS));
            }
        } else if next_phase == SpanPhase::Failed {
            prev.error = Some("failed".into());
        }
        fx.persist_and_emit(prev.clone());
        true
    }

    fn try_extend_subagent_phase(
        tracker: &mut ThreadSpanTracker,
        subagent_id: &str,
        entry: &SubagentTranscriptEntry,
        fx: &mut PendingEffects,
    ) -> bool {
        let target_phase = match entry.kind {
            SubagentTranscriptEntryKind::Thought => SpanPhase::Thinking,
            SubagentTranscriptEntryKind::Message if entry.title != "Result" => SpanPhase::Streaming,
            _ => return false,
        };
        let Some(prev) = tracker
            .subagent_last_child_id
            .get(subagent_id)
            .cloned()
            .and_then(|id| tracker.spans.get_mut(&id))
        else {
            return false;
        };
        if prev.phase.is_terminal() || prev.phase != target_phase {
            return false;
        }
        if let Some(delta) = entry.detail.as_deref() {
            let mut buf = prev.detail.take().unwrap_or_default();
            buf.push_str(delta);
            let bounded = truncate_bytes_utf8(&buf, MAX_DETAIL_BYTES);
            prev.summary = concise_summary(&bounded);
            prev.detail = Some(bounded);
            fx.emit_only(prev.clone());
        }
        true
    }
}
