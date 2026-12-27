use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

use grein_core::summarize_subagent_children;

use crate::engine_port::{ExecutionSpan, SpanKind, SpanPhase};
use crate::status::now_epoch_ms;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraceTurnSummary {
    pub trace_id: String,
    pub turn_number: usize,
    pub started_at_ms: u64,
    pub ended_at_ms: Option<u64>,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub subagent_count: usize,
    pub wait_count: usize,
    pub phase: SpanPhase,
    pub summary: Option<String>,
    pub is_expanded: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TraceDisplayRow {
    TurnHeader(TraceTurnSummary),
    SpanRow {
        span: Box<ExecutionSpan>,
        depth: u8,
        turn_start_ms: u64,
        turn_end_ms: u64,
        has_children: bool,
        is_expanded: bool,
        collapsed_summary: Option<String>,
    },
}

struct TraceTurnGroup<'a> {
    trace_id: String,
    started_at_ms: u64,
    ended_at_ms: Option<u64>,
    turn_end_ms: u64,
    input_tokens: u64,
    output_tokens: u64,
    subagent_count: usize,
    wait_count: usize,
    phase: SpanPhase,
    summary: Option<String>,
    spans: Vec<&'a ExecutionSpan>,
}

fn infer_group_phase(spans: &[&ExecutionSpan]) -> SpanPhase {
    if spans
        .iter()
        .any(|s| s.phase == SpanPhase::WaitingPermission)
    {
        return SpanPhase::WaitingPermission;
    }
    if let Some(active) = spans
        .iter()
        .filter(|s| !s.phase.is_terminal())
        .max_by_key(|s| (s.started_at_ms, s.span_id.as_str()))
    {
        return active.phase;
    }
    if spans.iter().any(|s| s.phase == SpanPhase::Failed) {
        SpanPhase::Failed
    } else if spans.iter().any(|s| s.phase == SpanPhase::Cancelled) {
        SpanPhase::Cancelled
    } else {
        SpanPhase::Completed
    }
}

fn group_trace_turns(spans: &[ExecutionSpan]) -> Vec<TraceTurnGroup<'_>> {
    let mut by_trace: HashMap<&str, Vec<&ExecutionSpan>> = HashMap::new();
    for span in spans {
        by_trace
            .entry(span.trace_id.as_str())
            .or_default()
            .push(span);
    }

    let mut groups: Vec<TraceTurnGroup<'_>> = by_trace
        .into_iter()
        .map(|(trace_id, group)| {
            let turn_span = group
                .iter()
                .filter(|s| s.kind == SpanKind::Turn)
                .min_by_key(|s| (s.started_at_ms, s.span_id.as_str()))
                .copied();
            let started_at_ms = turn_span
                .map(|s| s.started_at_ms)
                .or_else(|| group.iter().map(|s| s.started_at_ms).min())
                .unwrap_or(0);
            let ended_at_ms = match turn_span {
                Some(ts) => ts.ended_at_ms.or_else(|| {
                    ts.phase.is_terminal().then(|| {
                        group
                            .iter()
                            .filter_map(|s| s.ended_at_ms)
                            .max()
                            .unwrap_or(ts.started_at_ms)
                    })
                }),
                None => group
                    .iter()
                    .all(|s| s.phase.is_terminal())
                    .then(|| group.iter().filter_map(|s| s.ended_at_ms).max())
                    .flatten(),
            };
            let turn_end_ms = ended_at_ms
                .unwrap_or_else(|| {
                    group
                        .iter()
                        .map(|s| s.ended_at_ms.unwrap_or(s.started_at_ms))
                        .max()
                        .unwrap_or(started_at_ms)
                })
                .max(started_at_ms);
            let input_tokens = turn_span.and_then(|s| s.input_tokens).unwrap_or_else(|| {
                group
                    .iter()
                    .filter(|s| s.kind != SpanKind::Turn)
                    .filter_map(|s| s.input_tokens)
                    .sum()
            });
            let output_tokens = turn_span.and_then(|s| s.output_tokens).unwrap_or_else(|| {
                group
                    .iter()
                    .filter(|s| s.kind != SpanKind::Turn)
                    .filter_map(|s| s.output_tokens)
                    .sum()
            });
            let subagent_count = group
                .iter()
                .filter(|s| s.kind == SpanKind::Subagent)
                .count();
            let wait_count = group
                .iter()
                .filter(|s| s.kind == SpanKind::WaitPermission)
                .count();
            let phase = turn_span
                .map(|s| s.phase)
                .unwrap_or_else(|| infer_group_phase(&group));
            let summary = turn_span.and_then(|s| s.summary.clone());

            TraceTurnGroup {
                trace_id: trace_id.to_string(),
                started_at_ms,
                ended_at_ms,
                turn_end_ms,
                input_tokens,
                output_tokens,
                subagent_count,
                wait_count,
                phase,
                summary,
                spans: group,
            }
        })
        .collect();

    groups.sort_by(|a, b| {
        a.started_at_ms
            .cmp(&b.started_at_ms)
            .then_with(|| a.trace_id.cmp(&b.trace_id))
    });
    groups
}

pub(crate) fn newest_trace_id(spans: &[ExecutionSpan]) -> Option<String> {
    group_trace_turns(spans).pop().map(|g| g.trace_id)
}

pub fn build_trace_display_rows(
    spans: &[ExecutionSpan],
    expanded_turns: &HashSet<String>,
    expanded_subagents: &HashSet<String>,
) -> Vec<TraceDisplayRow> {
    let groups = group_trace_turns(spans);
    let mut numbered: Vec<(usize, TraceTurnGroup<'_>)> = groups
        .into_iter()
        .enumerate()
        .map(|(idx, g)| (idx + 1, g))
        .collect();
    numbered.sort_by_key(|(num, g)| (Reverse(g.started_at_ms), Reverse(*num)));

    let mut rows = Vec::new();
    for (turn_number, group) in numbered {
        let is_expanded = expanded_turns.contains(&group.trace_id);
        let turn_start_ms = group.started_at_ms;
        let turn_end_ms = group.turn_end_ms;
        rows.push(TraceDisplayRow::TurnHeader(TraceTurnSummary {
            trace_id: group.trace_id.clone(),
            turn_number,
            started_at_ms: group.started_at_ms,
            ended_at_ms: group.ended_at_ms,
            input_tokens: group.input_tokens,
            output_tokens: group.output_tokens,
            subagent_count: group.subagent_count,
            wait_count: group.wait_count,
            phase: group.phase,
            summary: group.summary,
            is_expanded,
        }));
        if !is_expanded {
            continue;
        }

        let subagent_ids: HashSet<&str> = group
            .spans
            .iter()
            .filter(|s| s.kind == SpanKind::Subagent)
            .map(|s| s.span_id.as_str())
            .collect();

        let mut direct_children: Vec<&ExecutionSpan> = group
            .spans
            .iter()
            .copied()
            .filter(|s| {
                s.kind != SpanKind::Turn
                    && !s
                        .parent_span_id
                        .as_deref()
                        .is_some_and(|pid| pid != s.span_id && subagent_ids.contains(pid))
            })
            .collect();
        direct_children.sort_by(|a, b| {
            a.started_at_ms
                .cmp(&b.started_at_ms)
                .then_with(|| a.span_id.cmp(&b.span_id))
        });

        for span in direct_children {
            if span.kind == SpanKind::Subagent {
                let mut children: Vec<&ExecutionSpan> = group
                    .spans
                    .iter()
                    .copied()
                    .filter(|c| {
                        c.parent_span_id.as_deref() == Some(span.span_id.as_str())
                            && c.span_id != span.span_id
                    })
                    .collect();
                children.sort_by(|a, b| {
                    a.started_at_ms
                        .cmp(&b.started_at_ms)
                        .then_with(|| a.span_id.cmp(&b.span_id))
                });
                let has_children = !children.is_empty();
                let is_sub_expanded = expanded_subagents.contains(&span.span_id);
                let collapsed_summary =
                    (!is_sub_expanded).then(|| summarize_subagent_children(&children));
                rows.push(TraceDisplayRow::SpanRow {
                    span: Box::new(span.clone()),
                    depth: 0,
                    turn_start_ms,
                    turn_end_ms,
                    has_children,
                    is_expanded: is_sub_expanded,
                    collapsed_summary,
                });
                if is_sub_expanded {
                    for child in children {
                        rows.push(TraceDisplayRow::SpanRow {
                            span: Box::new(child.clone()),
                            depth: 1,
                            turn_start_ms,
                            turn_end_ms,
                            has_children: false,
                            is_expanded: false,
                            collapsed_summary: None,
                        });
                    }
                }
            } else {
                rows.push(TraceDisplayRow::SpanRow {
                    span: Box::new(span.clone()),
                    depth: 0,
                    turn_start_ms,
                    turn_end_ms,
                    has_children: false,
                    is_expanded: false,
                    collapsed_summary: None,
                });
            }
        }
    }
    rows
}

pub(crate) fn format_row_copy_text(row: &TraceDisplayRow) -> String {
    match row {
        TraceDisplayRow::TurnHeader(t) => {
            let mut lines = vec![format!(
                "Turn #{} [{}] {} · in:{} out:{}",
                t.turn_number, t.trace_id, t.phase, t.input_tokens, t.output_tokens
            )];
            if let Some(ref summary) = t.summary {
                if !summary.trim().is_empty() {
                    lines.push(summary.trim().to_string());
                }
            }
            lines.join("\n")
        }
        TraceDisplayRow::SpanRow { span, .. } => {
            let mut lines = vec![format!(
                "{} [{}] ({}, {}ms)",
                span.name,
                span.kind,
                span.phase,
                span.duration_ms(now_epoch_ms())
            )];
            if let Some(ref summary) = span.summary {
                if !summary.trim().is_empty() {
                    lines.push(format!("summary: {}", summary.trim()));
                }
            }
            if let Some(ref detail) = span.detail {
                if !detail.trim().is_empty() {
                    lines.push(detail.trim().to_string());
                }
            }
            if !span.file_paths.is_empty() {
                lines.push(format!("files: {}", span.file_paths.join(", ")));
            }
            if let Some(ref err) = span.error {
                if !err.trim().is_empty() {
                    lines.push(format!("error: {}", err.trim()));
                }
            }
            lines.join("\n")
        }
    }
}
