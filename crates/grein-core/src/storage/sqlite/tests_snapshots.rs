use rusqlite::params;
use uuid::Uuid;

use crate::error::CoreError;
use crate::model::{AuthorRole, ConversationNode, NodeId, SnapshotId, ThreadId};
use crate::port::dto::{SnapshotBackend, SnapshotTrigger, WorkspaceSnapshot};
use crate::port::outbound::SnapshotRepository;

use super::SqliteStorage;

fn setup_node_and_thread(storage: &SqliteStorage) -> (NodeId, ThreadId) {
    let root = ConversationNode::new_root(AuthorRole::User, "snapshot root");
    storage.insert_node(&root).expect("insert root node");
    let thread_id = storage
        .create_thread(root.id.0, Uuid::now_v7())
        .expect("create thread");
    (root.id, thread_id)
}

fn sample_snapshot(
    id: SnapshotId,
    thread_id: ThreadId,
    node_id: Option<NodeId>,
    workspace_root: &str,
    created_at_ms: i64,
    pinned: bool,
) -> WorkspaceSnapshot {
    WorkspaceSnapshot {
        id,
        thread_id,
        node_id,
        turn_id: Some("turn-1".to_string()),
        tool_call_id: Some("call-1".to_string()),
        tool_name: Some("edit_file".to_string()),
        trigger: SnapshotTrigger::PreEdit,
        label: Some("Before edit".to_string()),
        workspace_root: workspace_root.to_string(),
        worktree_path: format!("{workspace_root}/wt"),
        backend: SnapshotBackend::GitTree,
        git_ref: Some(format!("refs/grein/snapshots/{id}")),
        commit_oid: Some("1111111111111111111111111111111111111111".to_string()),
        tree_oid: Some("2222222222222222222222222222222222222222".to_string()),
        base_head_oid: Some("3333333333333333333333333333333333333333".to_string()),
        base_branch: Some("main".to_string()),
        shadow_path: None,
        files_changed: 4,
        insertions: 19,
        deletions: 7,
        pinned,
        created_at_ms,
    }
}

#[test]
fn crud_roundtrips_all_fields_and_handles_missing_refs() {
    let storage = SqliteStorage::in_memory().expect("in-memory sqlite");
    assert!(storage
        .table_exists("workspace_snapshots")
        .expect("workspace_snapshots exists"));

    let (node_id, thread_id) = setup_node_and_thread(&storage);
    let repo: &dyn SnapshotRepository = &storage;

    let snap_id = SnapshotId::new_v7();
    let mut snapshot = sample_snapshot(snap_id, thread_id, Some(node_id), "/ws/one", 1_000, false);
    repo.insert_snapshot(&snapshot).expect("insert snapshot");

    let fetched = repo
        .get_snapshot(&snap_id)
        .expect("get_snapshot")
        .expect("snapshot present");
    assert_eq!(fetched, snapshot);

    assert!(repo
        .set_snapshot_pinned(&snap_id, true)
        .expect("pin snapshot"));
    let pinned = repo
        .get_snapshot(&snap_id)
        .expect("get pinned")
        .expect("snapshot present");
    assert!(pinned.pinned);

    assert!(!repo
        .set_snapshot_pinned(&SnapshotId::new_v7(), true)
        .expect("pin missing snapshot returns false"));

    // Update via upsert with ShadowCopy backend and cleared optional fields.
    snapshot.backend = SnapshotBackend::ShadowCopy;
    snapshot.trigger = SnapshotTrigger::PreRestore;
    snapshot.git_ref = None;
    snapshot.commit_oid = None;
    snapshot.tree_oid = None;
    snapshot.shadow_path = Some("/tmp/shadow/snap-1".to_string());
    snapshot.pinned = false;
    snapshot.files_changed = 9;
    repo.insert_snapshot(&snapshot).expect("upsert snapshot");

    let updated = repo
        .get_snapshot(&snap_id)
        .expect("get updated")
        .expect("snapshot present");
    assert_eq!(updated, snapshot);

    // Missing node_id is omitted instead of failing FK constraint.
    let missing_node_snap_id = SnapshotId::new_v7();
    let missing_node_snap = sample_snapshot(
        missing_node_snap_id,
        thread_id,
        Some(NodeId::new_v7()),
        "/ws/one",
        2_000,
        false,
    );
    repo.insert_snapshot(&missing_node_snap)
        .expect("insert snapshot with missing node_id");
    let stored_missing_node = repo
        .get_snapshot(&missing_node_snap_id)
        .expect("get missing node snap")
        .expect("snapshot present");
    assert_eq!(stored_missing_node.node_id, None);

    // Missing thread_id returns ThreadNotFound.
    let missing_thread_snap = sample_snapshot(
        SnapshotId::new_v7(),
        ThreadId::new_v7(),
        None,
        "/ws/one",
        3_000,
        false,
    );
    assert!(matches!(
        repo.insert_snapshot(&missing_thread_snap),
        Err(CoreError::ThreadNotFound(_))
    ));

    assert!(repo.delete_snapshot(&snap_id).expect("delete snapshot"));
    assert!(!repo
        .delete_snapshot(&snap_id)
        .expect("delete missing snapshot"));
    assert!(repo
        .get_snapshot(&snap_id)
        .expect("get after delete")
        .is_none());
}

#[test]
fn latest_and_list_ordering_sort_newest_first_with_id_tiebreak() {
    let storage = SqliteStorage::in_memory().expect("in-memory sqlite");
    let (node_a, thread_a) = setup_node_and_thread(&storage);
    let (node_b, thread_b) = setup_node_and_thread(&storage);
    let repo: &dyn SnapshotRepository = &storage;

    assert!(repo
        .latest_snapshot_for_thread(&thread_a)
        .expect("empty latest")
        .is_none());

    let id_old = SnapshotId::from(Uuid::from_u128(10));
    let id_tie_low = SnapshotId::from(Uuid::from_u128(20));
    let id_tie_high = SnapshotId::from(Uuid::from_u128(30));
    let id_other_thread = SnapshotId::from(Uuid::from_u128(40));
    let id_other_ws = SnapshotId::from(Uuid::from_u128(50));

    for snap in [
        sample_snapshot(id_old, thread_a, Some(node_a), "/ws/a", 100, false),
        sample_snapshot(id_tie_low, thread_a, Some(node_a), "/ws/a", 200, false),
        sample_snapshot(id_tie_high, thread_a, Some(node_a), "/ws/a", 200, false),
        sample_snapshot(id_other_thread, thread_b, Some(node_b), "/ws/a", 250, false),
        sample_snapshot(id_other_ws, thread_b, Some(node_b), "/ws/b", 300, false),
    ] {
        repo.insert_snapshot(&snap).expect("insert snapshot");
    }

    let latest_a = repo
        .latest_snapshot_for_thread(&thread_a)
        .expect("latest_snapshot_for_thread")
        .expect("snapshot present");
    assert_eq!(latest_a.id, id_tie_high);

    let thread_a_ids: Vec<SnapshotId> = repo
        .list_snapshots_for_thread(&thread_a)
        .expect("list_snapshots_for_thread")
        .into_iter()
        .map(|s| s.id)
        .collect();
    assert_eq!(thread_a_ids, vec![id_tie_high, id_tie_low, id_old]);

    let ws_a_ids: Vec<SnapshotId> = repo
        .list_snapshots_for_workspace("/ws/a")
        .expect("list_snapshots_for_workspace")
        .into_iter()
        .map(|s| s.id)
        .collect();
    assert_eq!(
        ws_a_ids,
        vec![id_other_thread, id_tie_high, id_tie_low, id_old]
    );
}

#[test]
fn prune_snapshots_for_thread_exempts_pinned_and_isolates_threads() {
    let storage = SqliteStorage::in_memory().expect("in-memory sqlite");
    let (node_a, thread_a) = setup_node_and_thread(&storage);
    let (node_b, thread_b) = setup_node_and_thread(&storage);
    let repo: &dyn SnapshotRepository = &storage;

    let pinned_old = SnapshotId::from(Uuid::from_u128(1));
    let unpinned_1 = SnapshotId::from(Uuid::from_u128(2));
    let unpinned_2 = SnapshotId::from(Uuid::from_u128(3));
    let pinned_mid = SnapshotId::from(Uuid::from_u128(4));
    let unpinned_3 = SnapshotId::from(Uuid::from_u128(5));
    let unpinned_4 = SnapshotId::from(Uuid::from_u128(6));
    let other_thread_snap = SnapshotId::from(Uuid::from_u128(7));

    for snap in [
        sample_snapshot(pinned_old, thread_a, Some(node_a), "/ws/prune", 100, true),
        sample_snapshot(unpinned_1, thread_a, Some(node_a), "/ws/prune", 200, false),
        sample_snapshot(unpinned_2, thread_a, Some(node_a), "/ws/prune", 300, false),
        sample_snapshot(pinned_mid, thread_a, Some(node_a), "/ws/prune", 400, true),
        sample_snapshot(unpinned_3, thread_a, Some(node_a), "/ws/prune", 500, false),
        sample_snapshot(unpinned_4, thread_a, Some(node_a), "/ws/prune", 600, false),
        sample_snapshot(
            other_thread_snap,
            thread_b,
            Some(node_b),
            "/ws/prune",
            150,
            false,
        ),
    ] {
        repo.insert_snapshot(&snap).expect("insert snapshot");
    }

    let pruned = repo
        .prune_snapshots_for_thread(&thread_a, 2)
        .expect("prune keeping 2 unpinned");
    let pruned_ids: Vec<SnapshotId> = pruned.into_iter().map(|s| s.id).collect();
    assert_eq!(pruned_ids, vec![unpinned_2, unpinned_1]);

    let remaining_ids: Vec<SnapshotId> = repo
        .list_snapshots_for_thread(&thread_a)
        .expect("list after prune")
        .into_iter()
        .map(|s| s.id)
        .collect();
    assert_eq!(
        remaining_ids,
        vec![unpinned_4, unpinned_3, pinned_mid, pinned_old]
    );

    // Pruning with max_snapshots = 0 drops remaining unpinned while keeping pinned rows.
    let pruned_zero = repo
        .prune_snapshots_for_thread(&thread_a, 0)
        .expect("prune with max=0");
    let pruned_zero_ids: Vec<SnapshotId> = pruned_zero.into_iter().map(|s| s.id).collect();
    assert_eq!(pruned_zero_ids, vec![unpinned_4, unpinned_3]);

    let remaining_pinned: Vec<SnapshotId> = repo
        .list_snapshots_for_thread(&thread_a)
        .expect("list pinned after max=0")
        .into_iter()
        .map(|s| s.id)
        .collect();
    assert_eq!(remaining_pinned, vec![pinned_mid, pinned_old]);

    // Other thread is untouched.
    assert_eq!(
        repo.list_snapshots_for_thread(&thread_b)
            .expect("list thread_b")
            .into_iter()
            .map(|s| s.id)
            .collect::<Vec<_>>(),
        vec![other_thread_snap]
    );
}

#[test]
fn foreign_keys_cascade_on_thread_delete_and_set_null_on_node_delete() {
    let storage = SqliteStorage::in_memory().expect("in-memory sqlite");
    let (root_a, thread_a) = setup_node_and_thread(&storage);
    let (root_b, thread_b) = setup_node_and_thread(&storage);

    let extra_node = ConversationNode::new(
        NodeId::new_v7(),
        Some(root_a),
        AuthorRole::Assistant,
        "child response".to_string(),
    );
    storage.insert_node(&extra_node).expect("insert child node");

    let snap_a_id = SnapshotId::new_v7();
    let snap_b_id = SnapshotId::new_v7();
    storage
        .insert_snapshot(&sample_snapshot(
            snap_a_id,
            thread_a,
            Some(extra_node.id),
            "/ws/fk",
            100,
            false,
        ))
        .expect("insert snap_a");
    storage
        .insert_snapshot(&sample_snapshot(
            snap_b_id,
            thread_b,
            Some(root_b),
            "/ws/fk",
            200,
            false,
        ))
        .expect("insert snap_b");

    // Deleting extra_node triggers ON DELETE SET NULL on workspace_snapshots.node_id.
    {
        let conn = storage.lock().expect("lock sqlite");
        let deleted = conn
            .execute(
                "DELETE FROM nodes WHERE id = ?1",
                params![extra_node.id.to_string()],
            )
            .expect("delete unreferenced child node");
        assert_eq!(deleted, 1);
    }

    let snap_after_node_delete = storage
        .get_snapshot(&snap_a_id)
        .expect("get snap_a")
        .expect("snap_a survives node delete");
    assert_eq!(snap_after_node_delete.node_id, None);

    // Deleting thread_a triggers ON DELETE CASCADE on workspace_snapshots.
    assert!(storage.delete_thread(thread_a).expect("delete thread_a"));
    assert!(storage
        .get_snapshot(&snap_a_id)
        .expect("get snap_a after thread delete")
        .is_none());
    assert!(storage
        .get_snapshot(&snap_b_id)
        .expect("get snap_b")
        .is_some());
}
