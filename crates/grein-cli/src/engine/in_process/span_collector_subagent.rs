use std::collections::HashMap;

use grein_core::port::dto::{
    ExecutionSpan, SpanKind, SpanPhase, SubagentSnapshot, SubagentStatus, SubagentTranscriptEntry,
    SubagentTranscriptEntryKind,
};

use super::super::super::types::truncate_chars_with_ellipsis;
use super::tracker::{
    concise_summary, truncate_bytes_utf8, PendingEffects, ThreadSpanTracker,
    DETAIL_EMIT_THROTTLE_MS, MAX_DETAIL_BYTES, MAX_ERROR_CHARS,
};
use super::SpanCollectorHost;

#[derive(Clone, Copy, Default)]
struct ChildTimestamps {
    start_explicit: bool,
    end_explicit: bool,
}

fn subagent_child_order_key<'a>(span: &'a ExecutionSpan, subagent_id: &str) -> (u8, u64, &'a str) {
    if let Some(idx) = span
        .span_id
        .strip_prefix("subchild:")
        .and_then(|r| r.strip_prefix(subagent_id))
        .and_then(|r| r.strip_prefix(':'))
        .and_then(|raw| raw.parse::<u64>().ok())
    {
        (0, idx, span.span_id.as_str())
    } else {
        (1, span.started_at_ms, span.span_id.as_str())
    }
}

fn child_span_same_identity(existing: &ExecutionSpan, candidate: &ExecutionSpan) -> bool {
    existing.kind == candidate.kind && existing.name == candidate.name
}

fn child_span_content_eq(
    existing: &ExecutionSpan,
    candidate: &ExecutionSpan,
    ts_meta: ChildTimestamps,
) -> bool {
    existing.kind == candidate.kind
        && existing.name == candidate.name
        && existing.phase == candidate.phase
        && existing.summary == candidate.summary
        && existing.detail == candidate.detail
        && existing.error == candidate.error
        && existing.file_paths == candidate.file_paths
        && existing.exit_code == candidate.exit_code
        && existing.input_tokens == candidate.input_tokens
        && existing.output_tokens == candidate.output_tokens
        && (!ts_meta.start_explicit || existing.started_at_ms == candidate.started_at_ms)
        && existing.ended_at_ms.is_some() == candidate.ended_at_ms.is_some()
        && (!ts_meta.end_explicit || existing.ended_at_ms == candidate.ended_at_ms)
}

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
            if existing.phase.is_terminal() {
                return;
            }
            let phase_changed = existing.phase != phase;
            let name_changed = existing.name != name;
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
                tracker.last_detail_emit_ms.remove(&span_id);
                tracker.close_subagent_children(&span_id, false, phase, now, fx);
                fx.persist_and_emit(updated);
            } else {
                let should_emit = phase_changed
                    || name_changed
                    || tracker
                        .last_detail_emit_ms
                        .get(&span_id)
                        .is_none_or(|&last| now.saturating_sub(last) >= DETAIL_EMIT_THROTTLE_MS);
                if should_emit {
                    tracker.last_detail_emit_ms.insert(span_id, now);
                    fx.emit_only(existing.clone());
                }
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
            tracker.last_detail_emit_ms.insert(span_id.clone(), now);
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
            Self::replace_subagent_children(
                tracker,
                thread_id,
                subagent_id,
                &subagent_span_id,
                &trace_id,
                subagent_terminal,
                entries,
                now,
                fx,
            );
            return;
        }

        Self::apply_transcript_entries(
            tracker,
            thread_id,
            subagent_id,
            &subagent_span_id,
            &trace_id,
            subagent_terminal,
            entries,
            now,
            fx,
            None,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn replace_subagent_children(
        tracker: &mut ThreadSpanTracker,
        thread_id: &str,
        subagent_id: &str,
        subagent_span_id: &str,
        trace_id: &str,
        subagent_terminal: bool,
        entries: &[SubagentTranscriptEntry],
        now: u64,
        fx: &mut PendingEffects,
    ) {
        let mut old_children: Vec<ExecutionSpan> = tracker
            .spans
            .values()
            .filter(|s| s.parent_span_id.as_deref() == Some(subagent_span_id))
            .cloned()
            .collect();
        old_children.sort_by(|a, b| {
            subagent_child_order_key(a, subagent_id).cmp(&subagent_child_order_key(b, subagent_id))
        });

        if entries.is_empty() {
            if !old_children.is_empty() {
                tracker.spans.retain(|id, s| {
                    let keep = s.parent_span_id.as_deref() != Some(subagent_span_id);
                    if !keep {
                        tracker.last_detail_emit_ms.remove(id);
                    }
                    keep
                });
                tracker.subagent_last_child_id.remove(subagent_id);
                fx.delete_children_of
                    .push((thread_id.to_string(), subagent_span_id.to_string()));
            }
            return;
        }

        let mut scratch = ThreadSpanTracker::default();
        let mut scratch_fx = PendingEffects::default();
        let mut scratch_ts_meta: HashMap<String, ChildTimestamps> = HashMap::new();
        Self::apply_transcript_entries(
            &mut scratch,
            thread_id,
            subagent_id,
            subagent_span_id,
            trace_id,
            subagent_terminal,
            entries,
            now,
            &mut scratch_fx,
            Some(&mut scratch_ts_meta),
        );
        let mut new_children: Vec<ExecutionSpan> = scratch.spans.into_values().collect();
        new_children.sort_by(|a, b| {
            subagent_child_order_key(a, subagent_id).cmp(&subagent_child_order_key(b, subagent_id))
        });

        let can_diff_in_place = new_children.len() >= old_children.len()
            && old_children
                .iter()
                .zip(new_children.iter())
                .all(|(old, cand)| child_span_same_identity(old, cand));

        if !can_diff_in_place {
            tracker.spans.retain(|id, s| {
                let keep = s.parent_span_id.as_deref() != Some(subagent_span_id);
                if !keep {
                    tracker.last_detail_emit_ms.remove(id);
                }
                keep
            });
            tracker.subagent_last_child_id.remove(subagent_id);
            fx.delete_children_of
                .push((thread_id.to_string(), subagent_span_id.to_string()));
            for mut cand in new_children {
                let sid = tracker.next_subagent_child_id(subagent_id);
                cand.span_id = sid.clone();
                if cand.phase.is_terminal() {
                    fx.persist_and_emit(cand.clone());
                } else {
                    tracker.last_detail_emit_ms.insert(sid.clone(), now);
                    fx.emit_only(cand.clone());
                }
                tracker
                    .subagent_last_child_id
                    .insert(subagent_id.to_string(), sid.clone());
                tracker.spans.insert(sid, cand);
            }
            return;
        }

        let mut last_child_id: Option<String> = None;
        let mut new_iter = new_children.into_iter();
        for old in old_children {
            let Some(mut cand) = new_iter.next() else {
                break;
            };
            let ts_meta = scratch_ts_meta
                .get(&cand.span_id)
                .copied()
                .unwrap_or_default();
            if child_span_content_eq(&old, &cand, ts_meta) {
                last_child_id = Some(old.span_id);
                continue;
            }
            let span_id = old.span_id;
            cand.span_id = span_id.clone();
            if !ts_meta.start_explicit {
                cand.started_at_ms = old.started_at_ms;
            }
            if !ts_meta.end_explicit && old.phase == cand.phase && old.ended_at_ms.is_some() {
                cand.ended_at_ms = old.ended_at_ms;
            }
            if let Some(end) = cand.ended_at_ms {
                cand.ended_at_ms = Some(end.max(cand.started_at_ms));
            }
            if cand.phase.is_terminal() {
                tracker.last_detail_emit_ms.remove(&span_id);
                fx.persist_and_emit(cand.clone());
            } else {
                tracker.last_detail_emit_ms.insert(span_id.clone(), now);
                fx.emit_only(cand.clone());
            }
            tracker.spans.insert(span_id.clone(), cand);
            last_child_id = Some(span_id);
        }
        for mut cand in new_iter {
            let sid = tracker.next_subagent_child_id(subagent_id);
            cand.span_id = sid.clone();
            if cand.phase.is_terminal() {
                fx.persist_and_emit(cand.clone());
            } else {
                tracker.last_detail_emit_ms.insert(sid.clone(), now);
                fx.emit_only(cand.clone());
            }
            tracker.spans.insert(sid.clone(), cand);
            last_child_id = Some(sid);
        }
        match last_child_id {
            Some(id) => {
                tracker
                    .subagent_last_child_id
                    .insert(subagent_id.to_string(), id);
            }
            None => {
                tracker.subagent_last_child_id.remove(subagent_id);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_transcript_entries(
        tracker: &mut ThreadSpanTracker,
        thread_id: &str,
        subagent_id: &str,
        subagent_span_id: &str,
        trace_id: &str,
        subagent_terminal: bool,
        entries: &[SubagentTranscriptEntry],
        now: u64,
        fx: &mut PendingEffects,
        mut ts_meta: Option<&mut HashMap<String, ChildTimestamps>>,
    ) {
        for entry in entries {
            let has_explicit_ts = entry.timestamp_ms.is_some();
            let ts = entry.timestamp_ms.unwrap_or(now);
            if Self::try_update_prev_subagent_tool(tracker, subagent_id, entry, ts, fx) {
                if let (Some(meta_map), Some(last_id)) = (
                    ts_meta.as_deref_mut(),
                    tracker.subagent_last_child_id.get(subagent_id),
                ) {
                    meta_map.entry(last_id.clone()).or_default().end_explicit = has_explicit_ts;
                }
                continue;
            }
            if Self::try_extend_subagent_phase(tracker, subagent_id, entry, now, fx) {
                continue;
            }
            let closed_ids: Vec<String> = if ts_meta.is_some() {
                tracker
                    .spans
                    .values()
                    .filter(|s| {
                        !s.phase.is_terminal()
                            && s.parent_span_id.as_deref() == Some(subagent_span_id)
                            && s.kind == SpanKind::Phase
                    })
                    .map(|s| s.span_id.clone())
                    .collect()
            } else {
                Vec::new()
            };
            tracker.close_subagent_children(subagent_span_id, true, SpanPhase::Completed, ts, fx);
            if let Some(meta_map) = ts_meta.as_deref_mut() {
                for closed_id in closed_ids {
                    meta_map.entry(closed_id).or_default().end_explicit = has_explicit_ts;
                }
            }
            let (kind, name, mut phase, error) = match entry.kind {
                SubagentTranscriptEntryKind::ToolCall => (
                    SpanKind::Tool,
                    entry.title.clone(),
                    SpanPhase::Running,
                    None,
                ),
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
                SubagentTranscriptEntryKind::Thought => (
                    SpanKind::Phase,
                    "Thinking".into(),
                    SpanPhase::Thinking,
                    None,
                ),
                SubagentTranscriptEntryKind::Message if entry.title == "Result" => {
                    (SpanKind::Phase, "Result".into(), SpanPhase::Completed, None)
                }
                SubagentTranscriptEntryKind::Message => (
                    SpanKind::Phase,
                    "Streaming".into(),
                    SpanPhase::Streaming,
                    None,
                ),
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
                trace_id.to_string(),
                sid.clone(),
                Some(subagent_span_id.to_string()),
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
                tracker.last_detail_emit_ms.insert(sid.clone(), now);
                fx.emit_only(span.clone());
            }
            if let Some(meta_map) = ts_meta.as_deref_mut() {
                meta_map.insert(
                    sid.clone(),
                    ChildTimestamps {
                        start_explicit: has_explicit_ts,
                        end_explicit: phase.is_terminal() && has_explicit_ts,
                    },
                );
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
        now: u64,
        fx: &mut PendingEffects,
    ) -> bool {
        let target_phase = match entry.kind {
            SubagentTranscriptEntryKind::Thought => SpanPhase::Thinking,
            SubagentTranscriptEntryKind::Message if entry.title != "Result" => SpanPhase::Streaming,
            _ => return false,
        };
        let Some(prev_id) = tracker.subagent_last_child_id.get(subagent_id).cloned() else {
            return false;
        };
        let Some(prev) = tracker.spans.get_mut(&prev_id) else {
            return false;
        };
        if prev.phase.is_terminal() || prev.phase != target_phase {
            return false;
        }
        if let Some(delta) = entry.detail.as_deref() {
            let mut buf = prev.detail.take().unwrap_or_default();
            if buf.len() < MAX_DETAIL_BYTES {
                buf.push_str(delta);
                let bounded = truncate_bytes_utf8(&buf, MAX_DETAIL_BYTES);
                prev.summary = concise_summary(&bounded);
                prev.detail = Some(bounded);
            } else {
                prev.detail = Some(buf);
            }
            let should_emit = tracker
                .last_detail_emit_ms
                .get(&prev_id)
                .is_none_or(|&last| now.saturating_sub(last) >= DETAIL_EMIT_THROTTLE_MS);
            if should_emit {
                tracker.last_detail_emit_ms.insert(prev_id, now);
                fx.emit_only(prev.clone());
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handle_subagent_updated_does_not_resurrect_terminal_subagent() {
        for terminal_phase in [
            SpanPhase::Cancelled,
            SpanPhase::Failed,
            SpanPhase::Completed,
        ] {
            let mut tracker = ThreadSpanTracker::default();
            let mut fx = PendingEffects::default();
            tracker.open_turn("t-1", "u-1".into(), None, 10, &mut fx);

            let running = SubagentSnapshot {
                id: "sa-1".into(),
                role: "Researcher".into(),
                agent_type: "research".into(),
                model: None,
                activity: Some("searching".into()),
                status: SubagentStatus::Running,
                started_at_ms: 15,
                completed_at_ms: None,
            };
            SpanCollectorHost::handle_subagent_updated(&mut tracker, "t-1", &running, 15, &mut fx);
            tracker.close_span("subagent:sa-1", terminal_phase, 25, None, &mut fx);
            fx.emit.clear();
            fx.persist.clear();

            let late = SubagentSnapshot {
                id: "sa-1".into(),
                role: "Renamed".into(),
                agent_type: "research".into(),
                model: None,
                activity: Some("resurrected".into()),
                status: SubagentStatus::Running,
                started_at_ms: 15,
                completed_at_ms: None,
            };
            SpanCollectorHost::handle_subagent_updated(&mut tracker, "t-1", &late, 30, &mut fx);

            let span = tracker.spans.get("subagent:sa-1").expect("subagent span");
            assert_eq!(span.phase, terminal_phase);
            assert_eq!(span.ended_at_ms, Some(25));
            assert_eq!(span.summary.as_deref(), Some("searching"));
            assert!(fx.emit.is_empty());
            assert!(fx.persist.is_empty());
        }
    }

    #[test]
    fn handle_subagent_transcript_replace_queues_delete_and_keeps_monotonic_ids() {
        let mut tracker = ThreadSpanTracker::default();
        let mut fx = PendingEffects::default();

        let initial_entries = vec![
            SubagentTranscriptEntry {
                kind: SubagentTranscriptEntryKind::ToolCall,
                title: "Read".into(),
                detail: Some("a.rs".into()),
                timestamp_ms: Some(20),
            },
            SubagentTranscriptEntry {
                kind: SubagentTranscriptEntryKind::ToolCall,
                title: "Grep".into(),
                detail: Some("b.rs".into()),
                timestamp_ms: Some(21),
            },
        ];
        SpanCollectorHost::handle_subagent_transcript(
            &mut tracker,
            "t-1",
            "sa-1",
            1,
            &initial_entries,
            false,
            25,
            &mut fx,
        );
        assert!(tracker.spans.contains_key("subchild:sa-1:0"));
        assert!(tracker.spans.contains_key("subchild:sa-1:1"));

        let replacement_entries = vec![SubagentTranscriptEntry {
            kind: SubagentTranscriptEntryKind::ToolCall,
            title: "Glob".into(),
            detail: Some("*.rs".into()),
            timestamp_ms: Some(30),
        }];
        SpanCollectorHost::handle_subagent_transcript(
            &mut tracker,
            "t-1",
            "sa-1",
            2,
            &replacement_entries,
            true,
            35,
            &mut fx,
        );

        assert_eq!(
            fx.delete_children_of,
            vec![("t-1".to_string(), "subagent:sa-1".to_string())]
        );
        assert!(!tracker.spans.contains_key("subchild:sa-1:0"));
        assert!(!tracker.spans.contains_key("subchild:sa-1:1"));
        assert!(tracker.spans.contains_key("subchild:sa-1:2"));
    }

    #[test]
    fn handle_subagent_transcript_replace_diffs_unchanged_and_partial_updates() {
        let mut tracker = ThreadSpanTracker::default();
        let mut fx = PendingEffects::default();

        let base_entries = vec![
            SubagentTranscriptEntry {
                kind: SubagentTranscriptEntryKind::ToolCall,
                title: "Read".into(),
                detail: Some("a.rs".into()),
                timestamp_ms: Some(10),
            },
            SubagentTranscriptEntry {
                kind: SubagentTranscriptEntryKind::ToolCall,
                title: "Grep".into(),
                detail: Some("b.rs".into()),
                timestamp_ms: Some(11),
            },
        ];
        SpanCollectorHost::handle_subagent_transcript(
            &mut tracker,
            "t-1",
            "sa-diff",
            1,
            &base_entries,
            true,
            20,
            &mut fx,
        );
        assert!(fx.delete_children_of.is_empty());
        assert_eq!(fx.emit.len(), 4);
        fx.emit.clear();
        fx.persist.clear();

        SpanCollectorHost::handle_subagent_transcript(
            &mut tracker,
            "t-1",
            "sa-diff",
            2,
            &base_entries,
            true,
            520,
            &mut fx,
        );
        assert!(fx.delete_children_of.is_empty());
        assert!(fx.emit.is_empty(), "unchanged replace must emit nothing");
        assert!(
            fx.persist.is_empty(),
            "unchanged replace must persist nothing"
        );

        let mut extended = base_entries.clone();
        extended.push(SubagentTranscriptEntry {
            kind: SubagentTranscriptEntryKind::ToolCall,
            title: "Grep result".into(),
            detail: Some("found 2 matches".into()),
            timestamp_ms: Some(15),
        });
        extended.push(SubagentTranscriptEntry {
            kind: SubagentTranscriptEntryKind::ToolCall,
            title: "Glob".into(),
            detail: Some("*.rs".into()),
            timestamp_ms: Some(16),
        });
        SpanCollectorHost::handle_subagent_transcript(
            &mut tracker,
            "t-1",
            "sa-diff",
            3,
            &extended,
            true,
            1020,
            &mut fx,
        );
        assert!(fx.delete_children_of.is_empty());
        let emitted_names: Vec<&str> = fx.emit.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(emitted_names, vec!["Grep", "Glob"]);
        assert_eq!(fx.persist.len(), 1);
        assert_eq!(fx.persist[0].span_id, "subchild:sa-diff:1");
        assert_eq!(fx.persist[0].phase, SpanPhase::Completed);
        assert_eq!(
            tracker
                .subagent_last_child_id
                .get("sa-diff")
                .map(String::as_str),
            Some("subchild:sa-diff:2")
        );
        assert!(tracker.spans.contains_key("subchild:sa-diff:0"));
        assert!(tracker.spans.contains_key("subchild:sa-diff:1"));
        assert!(tracker.spans.contains_key("subchild:sa-diff:2"));
    }

    #[test]
    fn handle_subagent_transcript_replace_ignores_ticking_none_timestamps() {
        let mut tracker = ThreadSpanTracker::default();
        let mut fx = PendingEffects::default();

        let entries = vec![
            SubagentTranscriptEntry {
                kind: SubagentTranscriptEntryKind::Thought,
                title: "Thinking".into(),
                detail: Some("analyzing".into()),
                timestamp_ms: None,
            },
            SubagentTranscriptEntry {
                kind: SubagentTranscriptEntryKind::ToolCall,
                title: "Read".into(),
                detail: Some("lib.rs".into()),
                timestamp_ms: None,
            },
        ];
        SpanCollectorHost::handle_subagent_transcript(
            &mut tracker,
            "t-1",
            "sa-nots",
            1,
            &entries,
            true,
            100,
            &mut fx,
        );
        fx.emit.clear();
        fx.persist.clear();

        SpanCollectorHost::handle_subagent_transcript(
            &mut tracker,
            "t-1",
            "sa-nots",
            2,
            &entries,
            true,
            600,
            &mut fx,
        );
        assert!(fx.delete_children_of.is_empty());
        assert!(fx.emit.is_empty());
        assert!(fx.persist.is_empty());
    }

    #[test]
    fn handle_subagent_transcript_replace_empty_clears_existing_children() {
        let mut tracker = ThreadSpanTracker::default();
        let mut fx = PendingEffects::default();

        let entries = vec![SubagentTranscriptEntry {
            kind: SubagentTranscriptEntryKind::ToolCall,
            title: "Read".into(),
            detail: Some("main.rs".into()),
            timestamp_ms: Some(10),
        }];
        SpanCollectorHost::handle_subagent_transcript(
            &mut tracker,
            "t-1",
            "sa-empty",
            1,
            &entries,
            true,
            10,
            &mut fx,
        );
        assert!(tracker.spans.contains_key("subchild:sa-empty:0"));
        fx.delete_children_of.clear();

        SpanCollectorHost::handle_subagent_transcript(
            &mut tracker,
            "t-1",
            "sa-empty",
            2,
            &[],
            true,
            20,
            &mut fx,
        );
        assert_eq!(
            fx.delete_children_of,
            vec![("t-1".to_string(), "subagent:sa-empty".to_string())]
        );
        assert!(!tracker.spans.contains_key("subchild:sa-empty:0"));
    }

    #[test]
    fn handle_subagent_transcript_replace_identity_mismatch_deletes_and_rebuilds() {
        let mut tracker = ThreadSpanTracker::default();
        let mut fx = PendingEffects::default();

        let first = vec![SubagentTranscriptEntry {
            kind: SubagentTranscriptEntryKind::ToolCall,
            title: "Read".into(),
            detail: Some("a.rs".into()),
            timestamp_ms: Some(10),
        }];
        SpanCollectorHost::handle_subagent_transcript(
            &mut tracker,
            "t-1",
            "sa-mismatch",
            1,
            &first,
            true,
            10,
            &mut fx,
        );
        fx.delete_children_of.clear();

        let replaced = vec![SubagentTranscriptEntry {
            kind: SubagentTranscriptEntryKind::ToolCall,
            title: "Glob".into(),
            detail: Some("**/*.rs".into()),
            timestamp_ms: Some(20),
        }];
        SpanCollectorHost::handle_subagent_transcript(
            &mut tracker,
            "t-1",
            "sa-mismatch",
            2,
            &replaced,
            true,
            20,
            &mut fx,
        );
        assert_eq!(
            fx.delete_children_of,
            vec![("t-1".to_string(), "subagent:sa-mismatch".to_string())]
        );
        assert!(!tracker.spans.contains_key("subchild:sa-mismatch:0"));
        assert!(tracker.spans.contains_key("subchild:sa-mismatch:1"));
    }
}
