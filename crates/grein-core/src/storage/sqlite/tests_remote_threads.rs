use std::path::PathBuf;

use uuid::Uuid;

use crate::error::CoreError;
use crate::model::{
    AnchorId, AuthorRole, ConversationNode, NodeId, Thread, ThreadId, ThreadKind, ThreadStatus,
};
use crate::remote_group::RemoteGroupTarget;

use super::SqliteStorage;

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("{prefix}-{}", Uuid::now_v7()));
        std::fs::create_dir_all(&dir).expect("create temp test dir");
        Self(dir)
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn sample_remote_target() -> RemoteGroupTarget {
    RemoteGroupTarget::new("gpu-box.internal")
        .expect("host")
        .with_user("mlops")
        .expect("user")
        .with_port(2222)
        .expect("port")
        .with_remote_socket("/run/user/1000/grein.sock")
        .expect("socket")
        .with_remote_workspace_root("/srv/ml/repo")
        .expect("workspace root")
}

fn insert_remote_group(storage: &SqliteStorage, target: RemoteGroupTarget) -> Thread {
    let root = ConversationNode::new_root(AuthorRole::System, "");
    storage.insert_node(&root).expect("insert root");
    let thread = Thread::new(
        ThreadId::new_v7(),
        root.id,
        AnchorId::new_v7(),
        root.id,
        ThreadStatus::Idle,
    )
    .with_kind(ThreadKind::Group)
    .with_title("Group 1")
    .with_custom_name(Some("GPU Box".to_string()))
    .with_remote_target(target);
    storage.insert_thread(&thread).expect("insert remote group");
    thread
}

#[test]
fn remote_target_roundtrips_through_insert_get_and_list() {
    let storage = SqliteStorage::in_memory().expect("in-memory sqlite");
    let target = sample_remote_target();

    let thread = insert_remote_group(&storage, target.clone());

    let fetched = storage
        .get_thread(thread.id)
        .expect("get_thread")
        .expect("thread present");
    assert_eq!(fetched.remote_target.as_ref(), Some(&target));

    let listed = storage.list_threads().expect("list_threads");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].remote_target.as_ref(), Some(&target));
}

#[test]
fn replace_thread_root_preserves_remote_target() {
    let storage = SqliteStorage::in_memory().expect("in-memory sqlite");
    let target = sample_remote_target();
    let thread = insert_remote_group(&storage, target.clone());
    let new_root = ConversationNode::new_root(AuthorRole::System, "replaced");
    let mut replacement = thread.clone();
    replacement.set_root_node(new_root.id);
    replacement.set_active_leaf(new_root.id);

    storage
        .replace_thread_root(&thread.id, &new_root, &replacement)
        .expect("replace preserves remote_target");

    let after = storage
        .get_thread(thread.id)
        .expect("get_thread after replace")
        .expect("thread present");
    assert_eq!(after.remote_target.as_ref(), Some(&target));
}

#[test]
fn migration_adds_remote_target_json_idempotently_to_legacy_db() {
    let conn = rusqlite::Connection::open_in_memory().expect("open in-memory");
    conn.execute_batch(
        "CREATE TABLE nodes (
            id TEXT PRIMARY KEY NOT NULL,
            parent_id TEXT,
            role TEXT NOT NULL,
            content TEXT NOT NULL,
            created_at INTEGER NOT NULL
        );
        CREATE TABLE threads (
            id TEXT PRIMARY KEY NOT NULL,
            parent_node_id TEXT NOT NULL,
            anchor_id TEXT NOT NULL,
            active_leaf_id TEXT NOT NULL,
            status TEXT NOT NULL,
            created_at INTEGER NOT NULL,
            title TEXT NOT NULL DEFAULT ''
        );",
    )
    .expect("create legacy schema");

    let node_id = NodeId::new_v7();
    let thread_id = ThreadId::new_v7();
    let anchor_id = AnchorId::new_v7();
    conn.execute(
        "INSERT INTO nodes (id, parent_id, role, content, created_at) VALUES (?1, NULL, 'system', '', 1)",
        rusqlite::params![node_id.to_string()],
    )
    .expect("insert legacy node");
    conn.execute(
        "INSERT INTO threads (id, parent_node_id, anchor_id, active_leaf_id, status, created_at, title)
         VALUES (?1, ?2, ?3, ?2, 'idle', 1, 'Legacy')",
        rusqlite::params![thread_id.to_string(), node_id.to_string(), anchor_id.to_string()],
    )
    .expect("insert legacy thread");

    let storage = SqliteStorage::new(conn).expect("migrate legacy db");
    storage
        .run_migrations()
        .expect("idempotent second migration");

    let loaded = storage
        .get_thread(thread_id)
        .expect("load legacy thread")
        .expect("legacy thread present");
    assert_eq!(loaded.title, "Legacy");
    assert!(loaded.remote_target.is_none());
}

#[test]
fn tampered_remote_target_json_in_db_is_rejected_on_read() {
    let storage = SqliteStorage::in_memory().expect("in-memory sqlite");
    let root = ConversationNode::new_root(AuthorRole::System, "");
    storage.insert_node(&root).expect("insert root");
    let tid = storage
        .create_thread_with_kind(
            root.id,
            AnchorId::new_v7(),
            Some("Tampered Group"),
            None,
            ThreadKind::Group,
            None,
        )
        .expect("create group thread");

    {
        let conn = storage.lock().expect("lock sqlite");
        conn.execute(
            "UPDATE threads SET remote_target_json = ?1 WHERE id = ?2",
            rusqlite::params![r#"{"host":"-oProxyCommand=id"}"#, tid.to_string()],
        )
        .expect("inject tampered remote_target_json");
    }

    let get_err = storage
        .get_thread(tid)
        .expect_err("tampered row must fail on get_thread");
    let list_err = storage
        .list_threads()
        .expect_err("tampered row must fail on list_threads");

    assert!(matches!(get_err, CoreError::Validation(_)));
    assert!(matches!(list_err, CoreError::Validation(_)));
}

#[test]
fn non_group_thread_with_remote_target_is_rejected_on_insert() {
    let storage = SqliteStorage::in_memory().expect("in-memory sqlite");
    let root = ConversationNode::new_root(AuthorRole::System, "");
    storage.insert_node(&root).expect("insert root");
    let target = RemoteGroupTarget::new("devbox.internal").expect("host");

    for kind in [ThreadKind::Agent, ThreadKind::Terminal] {
        let invalid = Thread::new(
            ThreadId::new_v7(),
            root.id,
            AnchorId::new_v7(),
            root.id,
            ThreadStatus::Idle,
        )
        .with_kind(kind)
        .with_remote_target(target.clone());

        let err = storage
            .insert_thread(&invalid)
            .expect_err("non-group insert with remote_target must fail");

        assert!(matches!(err, CoreError::Validation(_)));
    }
}

#[test]
fn tampered_non_group_remote_target_json_is_rejected_on_read() {
    let storage = SqliteStorage::in_memory().expect("in-memory sqlite");
    let root = ConversationNode::new_root(AuthorRole::System, "");
    storage.insert_node(&root).expect("insert root");

    for kind in [ThreadKind::Agent, ThreadKind::Terminal] {
        let tid = storage
            .create_thread_with_kind(root.id, AnchorId::new_v7(), Some("Local"), None, kind, None)
            .expect("create non-group thread");
        {
            let conn = storage.lock().expect("lock sqlite");
            conn.execute(
                "UPDATE threads SET remote_target_json = ?1 WHERE id = ?2",
                rusqlite::params![r#"{"host":"devbox.internal"}"#, tid.to_string()],
            )
            .expect("tamper non-group row");
        }

        let get_err = storage
            .get_thread(tid)
            .expect_err("tampered non-group row must fail on get_thread");
        let list_err = storage
            .list_threads()
            .expect_err("tampered non-group row must fail on list_threads");

        assert!(matches!(get_err, CoreError::Validation(_)));
        assert!(matches!(list_err, CoreError::Validation(_)));
        storage.delete_thread(tid).expect("clean up tampered row");
    }
}

#[test]
fn legacy_workspace_migration_preserves_remote_target_without_local_cwd_backfill() {
    let temp = TempDirGuard::new("grein-remote-migrate-valid");
    let legacy_path = temp.0.join("valid_legacy.db");
    let target = RemoteGroupTarget::new("remote-host.internal")
        .expect("host")
        .with_remote_workspace_root("/srv/remote-only")
        .expect("root");
    let remote_group = {
        let legacy = SqliteStorage::open(&legacy_path).expect("open legacy");
        insert_remote_group(&legacy, target.clone())
    };
    let dest = SqliteStorage::in_memory().expect("dest");

    let inserted = dest
        .migrate_legacy_workspace_db(&legacy_path, Some("/local/anchor"), "k-valid")
        .expect("migrate valid legacy");

    assert!(inserted > 0);
    let migrated = dest
        .get_thread(remote_group.id)
        .expect("get migrated")
        .expect("present");
    assert_eq!(migrated.remote_target.as_ref(), Some(&target));
    assert!(migrated.cwd.is_none());
    assert!(migrated.workspace_root.is_none());
}

#[test]
fn legacy_workspace_migration_without_anchor_migrates_root_remote_group() {
    let temp = TempDirGuard::new("grein-remote-migrate-no-anchor");
    let legacy_path = temp.0.join("no_anchor_legacy.db");
    let target = RemoteGroupTarget::new("remote-host.internal").expect("host");
    let remote_group = {
        let legacy = SqliteStorage::open(&legacy_path).expect("open legacy");
        insert_remote_group(&legacy, target.clone())
    };
    let dest = SqliteStorage::in_memory().expect("dest");

    let inserted = dest
        .migrate_legacy_workspace_db(&legacy_path, None, "k-no-anchor")
        .expect("migrate remote group without local anchor");

    assert!(inserted > 0);
    let migrated = dest
        .get_thread(remote_group.id)
        .expect("get migrated")
        .expect("present");
    assert_eq!(migrated.remote_target.as_ref(), Some(&target));
}

#[test]
fn legacy_workspace_migration_rejects_tampered_remote_target_json() {
    let temp = TempDirGuard::new("grein-remote-migrate-tampered");
    let legacy_path = temp.0.join("tampered_legacy.db");
    {
        let tampered = SqliteStorage::open(&legacy_path).expect("open tampered");
        let root = ConversationNode::new_root(AuthorRole::System, "");
        tampered.insert_node(&root).expect("insert root");
        let bad_tid = tampered
            .create_thread_with_kind(
                root.id,
                AnchorId::new_v7(),
                Some("Bad Group"),
                None,
                ThreadKind::Group,
                None,
            )
            .expect("create bad group");
        let conn = tampered.lock().expect("lock");
        conn.execute(
            "UPDATE threads SET remote_target_json = ?1 WHERE id = ?2",
            rusqlite::params![r#"{"host":"-Jevil"}"#, bad_tid.to_string()],
        )
        .expect("tamper row");
    }
    let dest = SqliteStorage::in_memory().expect("dest");

    let err = dest
        .migrate_legacy_workspace_db(&legacy_path, Some("/local/anchor"), "k-bad")
        .expect_err("tampered legacy db must be rejected");

    assert!(matches!(err, CoreError::Validation(_)));
}

#[test]
fn legacy_workspace_migration_rejects_non_group_remote_target_json() {
    let temp = TempDirGuard::new("grein-remote-migrate-nongroup");
    let legacy_path = temp.0.join("nongroup_legacy.db");
    {
        let nongroup = SqliteStorage::open(&legacy_path).expect("open nongroup");
        let root = ConversationNode::new_root(AuthorRole::System, "");
        nongroup.insert_node(&root).expect("insert root");
        let agent_tid = nongroup
            .create_thread_with_title(root.id, AnchorId::new_v7(), "Tampered Agent")
            .expect("create agent");
        let conn = nongroup.lock().expect("lock");
        conn.execute(
            "UPDATE threads SET remote_target_json = ?1 WHERE id = ?2",
            rusqlite::params![r#"{"host":"box.internal"}"#, agent_tid.to_string()],
        )
        .expect("tamper agent row");
    }
    let dest = SqliteStorage::in_memory().expect("dest");

    let err = dest
        .migrate_legacy_workspace_db(&legacy_path, Some("/local/anchor"), "k-ng")
        .expect_err("non-group legacy row with remote_target must be rejected");

    assert!(matches!(err, CoreError::Validation(_)));
}
