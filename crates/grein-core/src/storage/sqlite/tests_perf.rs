use std::collections::HashSet;

use uuid::Uuid;

use crate::model::{AuthorRole, ConversationNode};
use crate::port::outbound::SessionRepository;

use super::SqliteStorage;

#[test]
fn sqlite_pragmas_use_normal_synchronous_mode() {
    let storage = SqliteStorage::in_memory().expect("in-memory sqlite");
    let sync_mode: i64 = {
        let conn = storage.lock().expect("lock sqlite");
        conn.query_row("PRAGMA synchronous;", [], |row| row.get(0))
            .expect("query PRAGMA synchronous")
    };
    assert_eq!(sync_mode, 1, "expected PRAGMA synchronous = NORMAL (1)");
}

#[test]
fn sqlite_migrations_create_all_performance_indexes_idempotently() {
    let storage = SqliteStorage::in_memory().expect("in-memory sqlite");
    storage.run_migrations().expect("rerun migrations");

    let expected_indexes = [
        "idx_race_sessions_winner_thread",
        "idx_nodes_created_at",
        "idx_threads_created_at",
        "idx_threads_active_leaf",
        "idx_race_sessions_fork_node",
        "idx_node_anchors_anchor",
        "idx_execution_spans_thread_parent",
    ];

    let existing: HashSet<String> = {
        let conn = storage.lock().expect("lock sqlite");
        let mut stmt = conn
            .prepare("SELECT name FROM sqlite_master WHERE type = 'index'")
            .expect("prepare index query");
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .expect("query indexes");
        rows.collect::<Result<HashSet<_>, _>>()
            .expect("collect indexes")
    };

    for idx in expected_indexes {
        assert!(
            existing.contains(idx),
            "missing expected index {idx} in sqlite_master"
        );
    }
}

#[test]
fn list_node_headers_matches_list_nodes_order_and_internal_root_predicate() {
    let storage = SqliteStorage::in_memory().expect("in-memory sqlite");

    let empty_sys_root = ConversationNode::new_root(AuthorRole::System, "");
    let init_sys_root = ConversationNode::new_root(AuthorRole::System, "Session initialized");
    let custom_sys_root = ConversationNode::new_root(AuthorRole::System, "Custom prompt");
    let user_root = ConversationNode::new_root(AuthorRole::User, "");
    let child_empty_sys = ConversationNode::new(
        Uuid::now_v7(),
        Some(empty_sys_root.id),
        AuthorRole::System,
        String::new(),
    );
    let child_user = ConversationNode::new(
        Uuid::now_v7(),
        Some(child_empty_sys.id),
        AuthorRole::User,
        "payload".repeat(100),
    );

    for node in [
        &empty_sys_root,
        &init_sys_root,
        &custom_sys_root,
        &user_root,
        &child_empty_sys,
        &child_user,
    ] {
        storage.insert_node(node).expect("insert node");
    }

    let nodes = storage.list_nodes().expect("list_nodes");
    let headers_direct = storage.list_node_headers().expect("list_node_headers");
    let repo: &dyn SessionRepository = &storage;
    let headers_trait = repo.list_node_headers().expect("trait list_node_headers");

    assert_eq!(headers_direct, headers_trait);
    assert_eq!(headers_direct.len(), nodes.len());

    let expected_flags = [true, true, false, false, false, false];
    for ((node, header), expected_internal) in nodes
        .iter()
        .zip(headers_direct.iter())
        .zip(expected_flags.iter())
    {
        assert_eq!(header.id, node.id);
        assert_eq!(header.parent_id, node.parent_id);
        assert_eq!(header.role, node.role);
        assert_eq!(header.is_internal_root, *expected_internal);
    }
}
