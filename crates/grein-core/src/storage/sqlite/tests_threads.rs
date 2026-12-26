use uuid::Uuid;

use crate::error::CoreError;
use crate::model::{
    AnchorId, AuthorRole, ConversationNode, NodeId, RaceId, SnapshotId, Thread, ThreadId,
    ThreadStatus,
};
use crate::port::dto::{
    ExecutionSpan, RaceSnapshot, RaceStatus, RacerSnapshot, RacerStatus, SnapshotBackend,
    SnapshotTrigger, SpanKind, SpanPhase, WorkspaceSnapshot, EXECUTION_SPAN_SCHEMA_VERSION,
};

use super::SqliteStorage;

fn make_snapshot(thread_id: ThreadId, node_id: NodeId, pinned: bool) -> WorkspaceSnapshot {
    WorkspaceSnapshot {
        id: SnapshotId::new_v7(),
        thread_id,
        node_id: Some(node_id),
        turn_id: Some("turn-1".to_string()),
        tool_call_id: None,
        tool_name: None,
        trigger: SnapshotTrigger::Manual,
        label: Some("checkpoint".to_string()),
        workspace_root: "/ws/clear".to_string(),
        worktree_path: "/ws/clear".to_string(),
        backend: SnapshotBackend::GitTree,
        git_ref: Some("refs/grein/snapshots/1".to_string()),
        commit_oid: None,
        tree_oid: None,
        base_head_oid: None,
        base_branch: Some("main".to_string()),
        shadow_path: None,
        files_changed: 1,
        insertions: 2,
        deletions: 0,
        pinned,
        created_at_ms: 1_000,
    }
}

fn make_span(thread_id: ThreadId, span_id: &str) -> ExecutionSpan {
    ExecutionSpan {
        schema_version: EXECUTION_SPAN_SCHEMA_VERSION.to_string(),
        trace_id: "trace-1".to_string(),
        span_id: span_id.to_string(),
        parent_span_id: None,
        thread_id: thread_id.to_string(),
        kind: SpanKind::Turn,
        name: "turn".to_string(),
        phase: SpanPhase::Completed,
        started_at_ms: 1_000,
        ended_at_ms: Some(1_100),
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
fn replace_thread_root_in_place_preserves_snapshots_races_spans_and_children() {
    let storage = SqliteStorage::in_memory().expect("in-memory sqlite");
    let old_root = ConversationNode::new_root(AuthorRole::System, "old root");
    storage.insert_node(&old_root).expect("insert old root");

    let anchor_id = AnchorId::new_v7();
    let parent_tid = storage
        .create_thread_with_title(old_root.id, anchor_id, "Main")
        .expect("create parent thread");
    storage
        .update_thread_acp_session_id(&parent_tid, Some("acp-old"))
        .expect("set acp session id");
    storage
        .update_thread_status(parent_tid, ThreadStatus::Streaming)
        .expect("set streaming");

    let child_tid = storage
        .create_thread_with_parent(old_root.id, anchor_id, Some("Child"), Some(parent_tid))
        .expect("create child thread");

    let pinned_snap = make_snapshot(parent_tid, old_root.id, true);
    let unpinned_snap = make_snapshot(parent_tid, old_root.id, false);
    storage
        .insert_snapshot(&pinned_snap)
        .expect("insert pinned snapshot");
    storage
        .insert_snapshot(&unpinned_snap)
        .expect("insert unpinned snapshot");

    let span = make_span(parent_tid, "span-keep");
    storage
        .upsert_execution_span(&span)
        .expect("upsert execution span");

    let race_id = RaceId::new_v7();
    let race = RaceSnapshot {
        id: race_id,
        parent_thread_id: parent_tid,
        fork_node_id: old_root.id,
        prompt: "race prompt".to_string(),
        workspace_root: "/ws/clear".to_string(),
        base_cwd: "/ws/clear".to_string(),
        base_ref: None,
        base_branch: Some("main".to_string()),
        base_dirty: false,
        status: RaceStatus::Resolved,
        winner_thread_id: Some(child_tid),
        resolution_mode: None,
        created_at_ms: 1_000,
        resolved_at_ms: Some(2_000),
        racers: vec![RacerSnapshot {
            slot: 0,
            thread_id: child_tid,
            provider_id: Some("claude".to_string()),
            model_override: None,
            effort_override: None,
            label: Some("R0".to_string()),
            worktree_path: None,
            branch_name: None,
            status: RacerStatus::Applied,
            live_phase: None,
            started_at_ms: Some(1_000),
            ended_at_ms: Some(1_500),
            elapsed_ms: Some(500),
            files_changed: 0,
            insertions: 0,
            deletions: 0,
            input_tokens: 0,
            output_tokens: 0,
            preflight: None,
            error: None,
        }],
    };
    storage.upsert_race(&race).expect("upsert race");

    let new_root = ConversationNode::new_root(AuthorRole::System, "new root");
    let mut replacement = storage
        .get_thread(parent_tid)
        .expect("get parent")
        .expect("parent exists");
    replacement.set_root_node(new_root.id);
    replacement.set_active_leaf(new_root.id);
    replacement.acp_session_id = None;
    replacement.set_status(ThreadStatus::Idle);

    storage
        .replace_thread_root(&parent_tid, &new_root, &replacement)
        .expect("in-place replace_thread_root");

    let updated = storage
        .get_thread(parent_tid)
        .expect("get updated parent")
        .expect("parent still exists");
    assert_eq!(updated.parent_node_id, new_root.id);
    assert_eq!(updated.active_leaf_id, new_root.id);
    assert_eq!(updated.acp_session_id, None);
    assert_eq!(updated.status, ThreadStatus::Idle);

    let snapshots = storage
        .list_snapshots_for_thread(&parent_tid)
        .expect("list snapshots");
    assert_eq!(snapshots.len(), 2);
    assert!(snapshots.iter().any(|s| s.id == pinned_snap.id && s.pinned));
    assert!(snapshots.iter().any(|s| s.id == unpinned_snap.id && !s.pinned));

    let persisted_race = storage
        .get_race(&race_id)
        .expect("get race")
        .expect("race survives in-place replace_thread_root");
    assert_eq!(persisted_race.winner_thread_id, Some(child_tid));
    assert_eq!(persisted_race.racers.len(), 1);
    assert_eq!(persisted_race.racers[0].thread_id, child_tid);

    let spans = storage
        .list_execution_spans(&parent_tid.to_string(), 10)
        .expect("list spans");
    assert_eq!(spans, vec![span]);

    let child_after = storage
        .get_thread(child_tid)
        .expect("get child")
        .expect("child survives");
    assert_eq!(child_after.parent_thread_id, Some(parent_tid));

    // Also verify in-place replacement of winner/racer thread does not trigger SET NULL / CASCADE.
    let child_new_root = ConversationNode::new_root(AuthorRole::System, "child new root");
    let mut child_replacement = child_after;
    child_replacement.set_root_node(child_new_root.id);
    child_replacement.set_active_leaf(child_new_root.id);
    storage
        .replace_thread_root(&child_tid, &child_new_root, &child_replacement)
        .expect("in-place replace on racer thread");

    let race_after_child = storage
        .get_race(&race_id)
        .expect("get race after child replace")
        .expect("race survives");
    assert_eq!(race_after_child.winner_thread_id, Some(child_tid));
    assert_eq!(race_after_child.racers.len(), 1);
}

#[test]
fn replace_thread_root_missing_thread_rolls_back_new_root() {
    let storage = SqliteStorage::in_memory().expect("in-memory sqlite");
    let missing_tid = ThreadId::new_v7();
    let new_root = ConversationNode::new_root(AuthorRole::System, "orphan root");
    let replacement = Thread::new(
        missing_tid,
        new_root.id,
        AnchorId::new_v7(),
        new_root.id,
        ThreadStatus::Idle,
    );

    let err = storage
        .replace_thread_root(&missing_tid, &new_root, &replacement)
        .expect_err("missing thread must error");
    assert!(matches!(err, CoreError::ThreadNotFound(_)));
    assert!(storage
        .get_node(&new_root.id.0)
        .expect("get node")
        .is_none());
}

#[test]
fn replace_thread_root_with_new_id_reparents_children() {
    let storage = SqliteStorage::in_memory().expect("in-memory sqlite");
    let old_root = ConversationNode::new_root(AuthorRole::System, "old root");
    storage.insert_node(&old_root).expect("insert old root");
    let anchor_id = AnchorId::new_v7();
    let old_tid = storage
        .create_thread_with_title(old_root.id, anchor_id, "Old")
        .expect("create old thread");
    let child_tid = storage
        .create_thread_with_parent(old_root.id, anchor_id, Some("Child"), Some(old_tid))
        .expect("create child");

    let new_root = ConversationNode::new_root(AuthorRole::System, "new root");
    let new_tid = ThreadId::new_v7();
    let replacement = Thread::new(new_tid, new_root.id, anchor_id, new_root.id, ThreadStatus::Idle)
        .with_title("New");

    storage
        .replace_thread_root(&old_tid, &new_root, &replacement)
        .expect("replace with new id");

    assert!(storage.get_thread(old_tid).expect("get old").is_none());
    assert!(storage.get_thread(new_tid).expect("get new").is_some());
    assert_eq!(
        storage
            .get_thread(child_tid)
            .expect("get child")
            .expect("child exists")
            .parent_thread_id,
        Some(new_tid)
    );
}

#[cfg(target_pointer_width = "64")]
#[test]
fn insert_anchor_rejects_line_number_exceeding_i64_max() {
    let storage = SqliteStorage::in_memory().expect("in-memory sqlite");
    let anchor_id = Uuid::now_v7();
    let anchor = crate::model::Anchor {
        level: 1,
        title: "Overflow".to_string(),
        slug: "overflow".to_string(),
        line_number: usize::MAX,
    };

    let err = storage
        .insert_anchor(&anchor_id, &anchor)
        .expect_err("line_number > i64::MAX must fail with CoreError::Validation");
    assert!(matches!(err, CoreError::Validation(_)));
    assert!(storage
        .get_anchor(anchor_id)
        .expect("get anchor")
        .is_none());
}
