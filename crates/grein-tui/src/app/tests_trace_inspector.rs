use std::collections::HashSet;

use super::trace_inspector::*;
use super::*;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use grein_core::{ExecutionSpan, SpanKind, SpanPhase, EXECUTION_SPAN_SCHEMA_VERSION};

fn make_span(
    span_id: &str,
    trace_id: &str,
    parent_span_id: Option<&str>,
    kind: SpanKind,
    name: &str,
    started_at_ms: u64,
    ended_at_ms: Option<u64>,
) -> ExecutionSpan {
    ExecutionSpan {
        schema_version: EXECUTION_SPAN_SCHEMA_VERSION.to_string(),
        span_id: span_id.to_string(),
        trace_id: trace_id.to_string(),
        thread_id: "t1".to_string(),
        parent_span_id: parent_span_id.map(str::to_string),
        kind,
        phase: if ended_at_ms.is_some() {
            SpanPhase::Completed
        } else {
            SpanPhase::Running
        },
        name: name.to_string(),
        started_at_ms,
        ended_at_ms,
        summary: Some(format!("{name} summary")),
        detail: Some(format!("{name} detail")),
        input_tokens: Some(10),
        output_tokens: Some(20),
        exit_code: None,
        error: None,
        file_paths: vec!["src/lib.rs".to_string()],
    }
}

#[test]
fn rows_order_turns_newest_first_and_expand_subagent_children() {
    let spans = vec![
        make_span("turn1", "tr-1", None, SpanKind::Turn, "Turn 1", 100, Some(200)),
        make_span("tool1", "tr-1", Some("turn1"), SpanKind::Tool, "read_file", 110, Some(150)),
        make_span("turn2", "tr-2", None, SpanKind::Turn, "Turn 2", 300, Some(500)),
        make_span("sub1", "tr-2", Some("turn2"), SpanKind::Subagent, "Researcher", 310, Some(480)),
        make_span("sub-tool", "tr-2", Some("sub1"), SpanKind::Tool, "grep", 320, Some(400)),
        make_span("wait1", "tr-2", Some("turn2"), SpanKind::WaitPermission, "approve edit", 485, Some(495)),
    ];
    let mut exp_turns = HashSet::from(["tr-2".to_string()]);
    let mut exp_subs = HashSet::new();
    let collapsed = build_trace_display_rows(&spans, &exp_turns, &exp_subs);
    assert!(matches!(collapsed[0], TraceDisplayRow::TurnHeader(ref t) if t.trace_id == "tr-2" && t.turn_number == 2));
    assert!(matches!(collapsed[1], TraceDisplayRow::SpanRow { ref span, depth: 0, has_children: true, is_expanded: false, collapsed_summary: Some(_), .. } if span.span_id == "sub1"));
    assert!(matches!(collapsed[2], TraceDisplayRow::SpanRow { ref span, depth: 0, .. } if span.span_id == "wait1"));
    assert!(matches!(collapsed[3], TraceDisplayRow::TurnHeader(ref t) if t.trace_id == "tr-1" && t.turn_number == 1 && !t.is_expanded));

    exp_subs.insert("sub1".to_string());
    exp_turns.insert("tr-1".to_string());
    let expanded = build_trace_display_rows(&spans, &exp_turns, &exp_subs);
    assert!(matches!(expanded[2], TraceDisplayRow::SpanRow { ref span, depth: 1, .. } if span.span_id == "sub-tool"));
}

#[test]
fn open_load_live_update_and_key_navigation_work() {
    let mut app = App::new();
    app.open_trace_inspector("t1");
    assert!(app.is_trace_inspector_visible());
    assert!(app
        .pending_actions
        .iter()
        .any(|a| matches!(a, AppAction::FetchExecutionTrace { thread_id } if thread_id == "t1")));

    app.apply_execution_spans_loaded(
        "t1",
        vec![
            make_span("s1", "tr-1", None, SpanKind::Turn, "Turn 1", 10, Some(20)),
            make_span("s2", "tr-2", None, SpanKind::Turn, "Turn 2", 30, None),
            make_span("s3", "tr-2", Some("s2"), SpanKind::Subagent, "Explore", 35, None),
            make_span("s4", "tr-2", Some("s3"), SpanKind::Tool, "read", 40, Some(45)),
        ],
    );
    let trace = app.interaction.trace_inspector.as_ref().unwrap();
    assert!(!trace.loading);
    assert!(trace.expanded_turns.contains("tr-2"));
    assert!(!trace.expanded_turns.contains("tr-1"));

    assert!(app.handle_key_trace_inspector(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE)));
    assert_eq!(app.interaction.trace_inspector.as_ref().unwrap().selected_row, 1);
    assert!(app.handle_key_trace_inspector(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE)));
    assert!(app
        .interaction
        .trace_inspector
        .as_ref()
        .unwrap()
        .expanded_subagents
        .contains("s3"));
    assert!(app.handle_key_trace_inspector(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)));
    assert!(app.interaction.trace_inspector.as_ref().unwrap().drilldown_open);
    assert!(app.handle_key_trace_inspector(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)));
    assert!(!app.interaction.trace_inspector.as_ref().unwrap().drilldown_open);
    assert!(app.is_trace_inspector_visible());

    assert!(app.handle_key_trace_inspector(KeyEvent::new(KeyCode::Char('e'), KeyModifiers::NONE)));
    assert!(app
        .pending_actions
        .iter()
        .any(|a| matches!(a, AppAction::ExportExecutionTrace { .. })));

    assert!(app.handle_key_trace_inspector(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE)));
    assert!(!app.is_trace_inspector_visible());
}

#[test]
fn trace_command_rejects_invalid_export_paths_and_jumps_to_subagent() {
    let mut app = App::new();
    app.open_trace_inspector("t1");
    app.apply_execution_spans_loaded(
        "t1",
        vec![
            make_span("s1", "tr-1", None, SpanKind::Turn, "Turn 1", 10, Some(20)),
            make_span("subagent:sa-s2", "tr-1", Some("s1"), SpanKind::Subagent, "Explore", 12, Some(18)),
        ],
    );

    app.execute_trace_command("export /tmp/missing-filename/", true);
    assert!(!app
        .pending_actions
        .iter()
        .any(|a| matches!(a, AppAction::ExportExecutionTrace { .. })));

    app.execute_trace_command("export my-trace.ndjson", true);
    assert!(app.pending_actions.iter().any(|a| matches!(
        a,
        AppAction::ExportExecutionTrace { path, spans } if path.ends_with("my-trace.ndjson") && spans.len() == 2
    )));

    assert!(app.handle_key_trace_inspector(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE)));
    assert!(app.handle_key_trace_inspector(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::NONE)));
    assert!(!app.is_trace_inspector_visible());
    assert_eq!(
        app.interaction.inspected_subagent,
        Some(("t1".to_string(), "sa-s2".to_string()))
    );
}
