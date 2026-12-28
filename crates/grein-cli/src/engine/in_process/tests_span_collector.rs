use std::sync::{Arc, Mutex};

use grein_acp::AcpUsage;
use grein_core::model::{AuthorRole, ConversationNode, ThreadId};
use grein_core::port::dto::{
    EngineStreamEvent, PermissionDecisionScope, SpanKind, SpanPhase, SubagentSnapshot,
    SubagentStatus, SubagentTranscriptEntry, SubagentTranscriptEntryKind,
};
use grein_core::port::outbound::SessionRepository;
use grein_core::storage::sqlite::SqliteStorage;
use serde_json::json;

use super::span_collector::{SpanCollectorHost, ThreadSpanTracker};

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
    host.note_tool_metadata(
        &tid,
        "tc-1",
        Some(&json!({"TargetFile": "src/lib.rs"})),
        &json!({}),
    );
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
    let turn = spans
        .iter()
        .find(|s| s.span_id == "turn:u-1")
        .expect("turn");
    assert_eq!(turn.phase, SpanPhase::Completed);
    assert_eq!(turn.input_tokens, Some(120));
    assert_eq!(turn.output_tokens, Some(45));
    let tool = spans
        .iter()
        .find(|s| s.span_id == "tool:tc-1")
        .expect("tool");
    assert_eq!(tool.parent_span_id.as_deref(), Some("turn:u-1"));
    assert_eq!(tool.file_paths, vec!["src/lib.rs".to_string()]);
    let perm1 = spans
        .iter()
        .find(|s| s.span_id == "perm:sess:1")
        .expect("perm1");
    assert_eq!(perm1.parent_span_id.as_deref(), Some("tool:tc-1"));
    assert_eq!(perm1.phase, SpanPhase::Completed);
    assert_eq!(perm1.summary.as_deref(), Some("allowed (once)"));
    let perm2 = spans
        .iter()
        .find(|s| s.span_id == "perm:sess:2")
        .expect("perm2");
    assert_eq!(perm2.phase, SpanPhase::Cancelled);
    assert_eq!(perm2.summary.as_deref(), Some("denied (deny)"));
    assert!(!spans
        .iter()
        .any(|s| s.detail.as_deref() == Some("ignored during tool")));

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
    assert!(merged
        .iter()
        .any(|s| s.span_id == "turn:u-1" && s.phase == SpanPhase::Completed));
    assert!(merged
        .iter()
        .any(|s| s.span_id == "turn:u-2" && s.phase == SpanPhase::Running));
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
            completed_at_ms: None,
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
        mid_spans
            .iter()
            .find(|s| s.span_id == "turn:u-perm")
            .unwrap()
            .phase,
        SpanPhase::WaitingPermission
    );

    host.on_permission_resolved(&tid, "req-deny", false, Some(PermissionDecisionScope::Deny));

    let spans = host.list_spans(&tid).expect("spans");
    let perm = spans
        .iter()
        .find(|s| s.span_id == "perm:req-deny")
        .expect("perm");
    assert_eq!(perm.phase, SpanPhase::Cancelled);
    let wait_phase = spans
        .iter()
        .find(|s| s.kind == SpanKind::Phase && s.name == "WaitingPermission")
        .expect("waiting phase");
    assert_eq!(wait_phase.phase, SpanPhase::Cancelled);
    let turn = spans
        .iter()
        .find(|s| s.span_id == "turn:u-perm")
        .expect("turn");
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
    let (_storage, tid, host, _emitted) = setup_collector();
    let specs = [
        (
            "u-1",
            "turn:u-1",
            None,
            SpanKind::Turn,
            "Turn",
            SpanPhase::Running,
        ),
        (
            "u-1",
            "tool:tc-1",
            Some("turn:u-1"),
            SpanKind::Tool,
            "Edit",
            SpanPhase::Running,
        ),
        (
            "u-1",
            "perm:req-1",
            Some("tool:tc-1"),
            SpanKind::WaitPermission,
            "Permission",
            SpanPhase::WaitingPermission,
        ),
        (
            "z-trace",
            "z-turn",
            None,
            SpanKind::Turn,
            "Turn",
            SpanPhase::Running,
        ),
        (
            "z-trace",
            "m-sub",
            Some("z-turn"),
            SpanKind::Subagent,
            "Subagent",
            SpanPhase::Running,
        ),
        (
            "z-trace",
            "a-tool",
            Some("m-sub"),
            SpanKind::Tool,
            "Read",
            SpanPhase::Running,
        ),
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

#[test]
fn on_cancel_requested_closes_open_permission_spans_as_cancelled() {
    let (_storage, tid, host, emitted) = setup_collector();
    host.on_stream_event(&EngineStreamEvent::UserTurnStarted {
        thread_id: tid.clone(),
        queue_id: None,
        user_node_id: "u-cp".into(),
        content: "run".into(),
        attachment_count: 0,
    });
    host.on_stream_event(&EngineStreamEvent::PermissionRequested {
        request_id: "req-open".into(),
        description: "Confirm".into(),
        thread_id: Some(tid.clone()),
        tool_name: Some("Bash".into()),
        options: Vec::new(),
    });
    emitted.lock().unwrap().clear();

    host.on_cancel_requested(&tid);

    let spans = host.list_spans(&tid).expect("spans");
    let perm = spans
        .iter()
        .find(|s| s.span_id == "perm:req-open")
        .expect("perm span");
    assert_eq!(perm.phase, SpanPhase::Cancelled);
    assert_eq!(perm.summary.as_deref(), Some("cancelled"));
    assert!(perm.ended_at_ms.is_some());
    assert!(emitted.lock().unwrap().iter().any(|ev| matches!(
        ev,
        EngineStreamEvent::ExecutionSpanUpdated { span, .. }
            if span.span_id == "perm:req-open" && span.phase == SpanPhase::Cancelled
    )));
}
