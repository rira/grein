use uuid::Uuid;

use crate::model::{AuthorRole, ConversationNode};
use crate::port::dto::{ExecutionSpan, SpanKind, SpanPhase, EXECUTION_SPAN_SCHEMA_VERSION};

use super::*;

fn setup_thread(storage: &SqliteStorage) -> String {
    let root = ConversationNode::new_root(AuthorRole::User, "root");
    storage.insert_node(&root).expect("insert root node");
    storage
        .create_thread(root.id.0, Uuid::now_v7())
        .expect("create thread")
        .to_string()
}

fn make_span_with(
    thread_id: &str,
    trace_id: &str,
    span_id: &str,
    parent_span_id: Option<&str>,
    kind: SpanKind,
    started_at_ms: u64,
    phase: SpanPhase,
) -> ExecutionSpan {
    ExecutionSpan {
        schema_version: EXECUTION_SPAN_SCHEMA_VERSION.to_string(),
        trace_id: trace_id.to_string(),
        span_id: span_id.to_string(),
        parent_span_id: parent_span_id.map(str::to_string),
        thread_id: thread_id.to_string(),
        kind,
        name: kind.as_str().to_string(),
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

#[test]
fn compute_leaf_first_prune_ids_ignores_self_edge() {
    let mut nodes = vec![
        SpanPruneNode {
            span_id: "turn-self".to_string(),
            parent_span_id: Some("turn-self".to_string()),
            parent_idx: None,
            is_turn: true,
            started_at_ms: 100,
        },
        SpanPruneNode {
            span_id: "tool-self".to_string(),
            parent_span_id: Some("tool-self".to_string()),
            parent_idx: None,
            is_turn: false,
            started_at_ms: 110,
        },
    ];

    let ids = compute_leaf_first_prune_ids(&mut nodes, 2);
    assert_eq!(ids, vec!["tool-self", "turn-self"]);
}

#[test]
fn compute_leaf_first_prune_ids_falls_back_for_cyclic_turn_spans() {
    let mut nodes = vec![
        SpanPruneNode {
            span_id: "turn-a".to_string(),
            parent_span_id: Some("turn-b".to_string()),
            parent_idx: None,
            is_turn: true,
            started_at_ms: 100,
        },
        SpanPruneNode {
            span_id: "turn-b".to_string(),
            parent_span_id: Some("turn-a".to_string()),
            parent_idx: None,
            is_turn: true,
            started_at_ms: 200,
        },
    ];

    let ids = compute_leaf_first_prune_ids(&mut nodes, 2);
    assert_eq!(ids, vec!["turn-a", "turn-b"]);
}

#[test]
fn prune_execution_spans_removes_self_and_cyclic_turn_spans_when_over_cap() {
    let storage = SqliteStorage::in_memory().expect("in-memory sqlite");
    let thread_id = setup_thread(&storage);

    let turn_self = make_span_with(
        &thread_id,
        "t-cyc-turn",
        "turn-self",
        Some("turn-self"),
        SpanKind::Turn,
        100,
        SpanPhase::Completed,
    );
    let turn_a = make_span_with(
        &thread_id,
        "t-cyc-turn",
        "turn-a",
        Some("turn-b"),
        SpanKind::Turn,
        200,
        SpanPhase::Completed,
    );
    let turn_b = make_span_with(
        &thread_id,
        "t-cyc-turn",
        "turn-b",
        Some("turn-a"),
        SpanKind::Turn,
        300,
        SpanPhase::Completed,
    );
    for span in [&turn_self, &turn_a, &turn_b] {
        storage.upsert_execution_span(span).expect("upsert span");
    }

    let deleted = storage
        .prune_execution_spans(&thread_id, 10, 1)
        .expect("prune cyclic turn spans");
    assert_eq!(deleted, 2);
    let remaining = storage
        .list_execution_spans(&thread_id, 10)
        .expect("list remaining");
    assert_eq!(remaining.len(), 1);
}
