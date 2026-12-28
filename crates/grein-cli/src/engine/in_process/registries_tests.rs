use grein_core::port::dto::{
    ExecutionSpan, PlanEntry, PlanEntryStatus, SpanKind, SpanPhase, SubagentSnapshot,
    SubagentStatus, EXECUTION_SPAN_SCHEMA_VERSION,
};

use super::*;

fn register_at_ms(reg: &InFlightTurnRegistry, thread_id: &str, now_ms: u64) -> u64 {
    let (abort_tx, _abort_rx) = watch::channel(false);
    let (_done_tx, done_rx) = watch::channel(false);
    reg.register_at(thread_id, abort_tx, done_rx, now_ms)
}

#[test]
fn register_initializes_activity_timestamps_and_remove_drops_them() {
    let reg = InFlightTurnRegistry::default();
    let seq = register_at_ms(&reg, "t-1", 10_000);

    let all = reg.all_activity_timestamps();
    assert_eq!(all.get("t-1"), Some(&(10_000, 10_000)));

    reg.remove_if_seq("t-1", seq.wrapping_add(1));
    assert!(reg.all_activity_timestamps().contains_key("t-1"));

    reg.remove_if_seq("t-1", seq);
    assert!(reg.all_activity_timestamps().is_empty());
}

#[test]
fn touch_activity_at_is_monotonic() {
    let reg = InFlightTurnRegistry::default();
    let _seq = register_at_ms(&reg, "t-1", 10_000);

    reg.touch_activity_at("t-1", 12_000);
    assert_eq!(
        reg.all_activity_timestamps().get("t-1"),
        Some(&(10_000, 12_000))
    );

    reg.touch_activity_at("t-1", 10_500);
    assert_eq!(
        reg.all_activity_timestamps().get("t-1"),
        Some(&(10_000, 12_000))
    );
}

#[test]
fn touch_activity_for_event_at_ignores_non_progress_events() {
    let reg = InFlightTurnRegistry::default();
    let _seq = register_at_ms(&reg, "t-1", 10_000);

    let ignored = [
        EngineStreamEvent::TurnQueueUpdated {
            thread_id: "t-1".to_string(),
            queued: Vec::new(),
            paused: false,
        },
        EngineStreamEvent::ThreadTitleUpdated {
            thread_id: "t-1".to_string(),
            title: "Renamed".to_string(),
        },
        EngineStreamEvent::ThreadStatusChanged {
            thread_id: "t-1".to_string(),
            status: "idle".to_string(),
        },
        EngineStreamEvent::PermissionRequested {
            request_id: "r-1".to_string(),
            description: "no thread".to_string(),
            thread_id: None,
            tool_name: None,
            options: Vec::new(),
        },
        EngineStreamEvent::SubagentUpdated {
            thread_id: "t-1".to_string(),
            subagent: SubagentSnapshot {
                id: "s-1".to_string(),
                role: "Research".to_string(),
                agent_type: "research".to_string(),
                model: None,
                activity: None,
                status: SubagentStatus::Running,
                started_at_ms: 1,
                completed_at_ms: None,
            },
        },
        EngineStreamEvent::SubagentTranscriptUpdated {
            thread_id: "t-1".to_string(),
            subagent_id: "s-1".to_string(),
            seq: 1,
            entries: Vec::new(),
            replace: false,
            has_rich_log: false,
        },
        EngineStreamEvent::ExecutionSpanUpdated {
            thread_id: "t-1".to_string(),
            span: Box::new(ExecutionSpan {
                schema_version: EXECUTION_SPAN_SCHEMA_VERSION.to_string(),
                trace_id: "tr-1".to_string(),
                span_id: "sp-1".to_string(),
                parent_span_id: None,
                thread_id: "t-1".to_string(),
                kind: SpanKind::Turn,
                name: "turn".to_string(),
                phase: SpanPhase::Running,
                started_at_ms: 1,
                ended_at_ms: None,
                input_tokens: None,
                output_tokens: None,
                summary: None,
                detail: None,
                file_paths: Vec::new(),
                exit_code: None,
                error: None,
            }),
        },
    ];
    for ev in &ignored {
        reg.touch_activity_for_event_at(ev, 25_000);
        assert_eq!(
            reg.all_activity_timestamps().get("t-1"),
            Some(&(10_000, 10_000)),
            "ignored event must not advance activity: {ev:?}"
        );
    }
}

#[test]
fn touch_activity_for_event_at_advances_all_progress_variants() {
    let progress_events = [
        EngineStreamEvent::UserTurnStarted {
            thread_id: "t-1".to_string(),
            queue_id: None,
            user_node_id: "u-1".to_string(),
            content: "go".to_string(),
            attachment_count: 0,
        },
        EngineStreamEvent::StreamChunk {
            thread_id: "t-1".to_string(),
            content: "hi".to_string(),
        },
        EngineStreamEvent::ThoughtChunk {
            thread_id: "t-1".to_string(),
            content: "hmm".to_string(),
        },
        EngineStreamEvent::ToolInvoked {
            thread_id: "t-1".to_string(),
            tool_name: "bash".to_string(),
            tool_call_id: None,
            summary: None,
            started_at_ms: None,
        },
        EngineStreamEvent::ToolProgress {
            thread_id: "t-1".to_string(),
            tool_call_id: None,
            tool_name: "bash".to_string(),
            status: None,
            summary: None,
            output: None,
            updated_at_ms: None,
        },
        EngineStreamEvent::ToolResult {
            thread_id: "t-1".to_string(),
            tool_name: "bash".to_string(),
            output: "ok".to_string(),
            tool_call_id: None,
            is_error: false,
            completed_at_ms: None,
        },
        EngineStreamEvent::ToolActivityUpdated {
            thread_id: "t-1".to_string(),
            tool_name: Some("bash".to_string()),
        },
        EngineStreamEvent::PlanUpdated {
            thread_id: "t-1".to_string(),
            entries: vec![PlanEntry {
                content: "step".to_string(),
                status: PlanEntryStatus::Pending,
                priority: None,
            }],
        },
        EngineStreamEvent::PermissionRequested {
            request_id: "r-2".to_string(),
            description: "allow?".to_string(),
            thread_id: Some("t-1".to_string()),
            tool_name: Some("bash".to_string()),
            options: Vec::new(),
        },
        EngineStreamEvent::ThreadStatusChanged {
            thread_id: "t-1".to_string(),
            status: "waiting".to_string(),
        },
        EngineStreamEvent::ThreadStatusChanged {
            thread_id: "t-1".to_string(),
            status: "streaming".to_string(),
        },
        EngineStreamEvent::ThreadStatusChanged {
            thread_id: "t-1".to_string(),
            status: "executing".to_string(),
        },
        EngineStreamEvent::ThreadStatusChanged {
            thread_id: "t-1".to_string(),
            status: "thinking".to_string(),
        },
        EngineStreamEvent::ThreadStatusChanged {
            thread_id: "t-1".to_string(),
            status: "connecting".to_string(),
        },
    ];

    let mut ts = 10_000u64;
    for ev in &progress_events {
        let reg = InFlightTurnRegistry::default();
        let _seq = register_at_ms(&reg, "t-1", 10_000);
        ts += 1_000;
        reg.touch_activity_for_event_at(ev, ts);
        assert_eq!(
            reg.all_activity_timestamps().get("t-1"),
            Some(&(10_000, ts)),
            "progress event must advance activity: {ev:?}"
        );
    }
}
