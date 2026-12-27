use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use grein_core::blackboard::{BlackboardEntry, BlackboardEntryKind};
use grein_core::model::{
    Anchor, AnchorId, AuthorRole, ConversationNode, NodeId, Thread, ThreadId, ThreadKind,
    ThreadStatus,
};
use grein_core::paths::workspace_db_path_with_base;
use grein_core::port::outbound::SessionRepository;
use grein_core::storage::SqliteStorage;
use rusqlite::{params, Connection};

fn unique_temp_dir(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "grein-migration-test-{label}-{}-{nanos}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

#[test]
fn thread_workspace_root_persists_and_migrates_idempotently(
) -> Result<(), Box<dyn std::error::Error>> {
    let conn = Connection::open_in_memory()?;
    conn.execute_batch(
        "CREATE TABLE nodes (
            id TEXT PRIMARY KEY NOT NULL,
            parent_id TEXT,
            role TEXT NOT NULL,
            content TEXT NOT NULL,
            created_at INTEGER NOT NULL,
            FOREIGN KEY (parent_id) REFERENCES nodes(id) ON DELETE RESTRICT
        );
        CREATE TABLE threads (
            id TEXT PRIMARY KEY NOT NULL,
            parent_node_id TEXT NOT NULL,
            anchor_id TEXT NOT NULL,
            active_leaf_id TEXT NOT NULL,
            status TEXT NOT NULL,
            created_at INTEGER NOT NULL,
            title TEXT NOT NULL DEFAULT '',
            acp_session_id TEXT,
            merged INTEGER NOT NULL DEFAULT 0,
            parent_thread_id TEXT,
            kind TEXT NOT NULL DEFAULT 'agent',
            cwd TEXT,
            custom_name TEXT,
            agent_provider TEXT,
            FOREIGN KEY (parent_node_id) REFERENCES nodes(id) ON DELETE RESTRICT,
            FOREIGN KEY (active_leaf_id) REFERENCES nodes(id) ON DELETE RESTRICT
        );",
    )?;

    let root = ConversationNode::new_root(AuthorRole::User, "hello");
    let legacy_tid = ThreadId::new_v7();
    let anchor_id = AnchorId::new_v7();
    conn.execute(
        "INSERT INTO nodes (id, parent_id, role, content, created_at) VALUES (?1, NULL, 'user', 'hello', 1)",
        params![root.id.to_string()],
    )?;
    conn.execute(
        "INSERT INTO threads (id, parent_node_id, anchor_id, active_leaf_id, status, created_at, title, kind, cwd)
         VALUES (?1, ?2, ?3, ?2, 'idle', 2, 'Main', 'agent', NULL)",
        params![legacy_tid.to_string(), root.id.to_string(), anchor_id.to_string()],
    )?;

    let storage = SqliteStorage::new(conn)?;
    storage.run_migrations()?;
    assert!(storage.table_exists("migrated_workspaces")?);

    let legacy_loaded = storage.get_thread(legacy_tid)?.expect("legacy thread");
    assert_eq!(legacy_loaded.workspace_root, None);

    let new_tid = ThreadId::new_v7();
    let new_thread = Thread::new(new_tid, root.id, anchor_id, root.id, ThreadStatus::Idle)
        .with_title("App")
        .with_cwd("/work/app/sub")
        .with_workspace_root("/work/app");
    storage.insert_thread(&new_thread)?;

    let fetched = storage.get_thread(new_tid)?.expect("inserted thread");
    assert_eq!(fetched.workspace_root(), Some("/work/app"));

    let all = storage.list_threads()?;
    assert_eq!(all.len(), 2);
    assert_eq!(all[1].workspace_root.as_deref(), Some("/work/app"));

    storage.set_thread_workspace_root(legacy_tid, Some("/work/legacy"))?;
    assert_eq!(
        storage
            .get_thread(legacy_tid)?
            .expect("updated")
            .workspace_root(),
        Some("/work/legacy")
    );

    let missing = storage.set_thread_workspace_root(ThreadId::new_v7(), Some("/nope"));
    assert!(missing.is_err());

    Ok(())
}

#[test]
fn legacy_workspace_migration_merges_backfills_and_is_idempotent(
) -> Result<(), Box<dyn std::error::Error>> {
    let dir = unique_temp_dir("merge");
    let legacy_db = dir.join("session.db");

    let legacy = SqliteStorage::open(&legacy_db)?;
    let root_node = ConversationNode::new_root(AuthorRole::System, "sys");
    let child_node = ConversationNode::new(
        NodeId::new_v7(),
        Some(root_node.id),
        AuthorRole::User,
        "question".to_string(),
    );
    legacy.insert_node(&root_node)?;
    legacy.insert_node(&child_node)?;

    let anchor_id = AnchorId::new_v7();
    let anchor = Anchor {
        level: 1,
        title: "Overview".to_string(),
        slug: "overview".to_string(),
        line_number: 1,
    };
    legacy.insert_anchor(&anchor_id.0, &anchor)?;
    legacy.link_node_anchor(child_node.id.0, anchor_id.0)?;

    let bb = BlackboardEntry::new("arch_key", "arch_val", BlackboardEntryKind::Decision);
    legacy.insert_blackboard_entry(&bb)?;

    let root_main_tid = ThreadId::new_v7();
    let root_main = Thread::new(
        root_main_tid,
        root_node.id,
        anchor_id,
        child_node.id,
        ThreadStatus::Idle,
    )
    .with_title("Main");
    legacy.insert_thread(&root_main)?;

    let custom_tid = ThreadId::new_v7();
    let mut custom_root = Thread::new(
        custom_tid,
        root_node.id,
        anchor_id,
        root_node.id,
        ThreadStatus::Idle,
    )
    .with_title("Main")
    .with_custom_name(Some("Pinned Name".to_string()));
    custom_root.cwd = Some("/work/my-repo".to_string());
    legacy.insert_thread(&custom_root)?;

    let child_tid = ThreadId::new_v7();
    let mut child_thread = Thread::new(
        child_tid,
        child_node.id,
        anchor_id,
        child_node.id,
        ThreadStatus::Idle,
    )
    .with_title("Worktree Task")
    .with_kind(ThreadKind::Terminal)
    .with_cwd("/work/wt/feat-x");
    child_thread.parent_thread_id = Some(root_main_tid);
    legacy.insert_thread(&child_thread)?;
    drop(legacy);

    let global = SqliteStorage::in_memory()?;

    let missing_count =
        global.migrate_legacy_workspace_db(&dir.join("missing.db"), Some("/work/my-repo"), "k0")?;
    assert_eq!(missing_count, 0);

    // Without anchor_cwd, root_main has cwd IS NULL so migration must be deferred (Ok(0), not recorded)
    let deferred_count = global.migrate_legacy_workspace_db(&legacy_db, None, "my-repo-1234")?;
    assert_eq!(deferred_count, 0);
    assert!(global.list_threads()?.is_empty());

    // Now supply anchor_cwd -> should migrate, backfill cwd/workspace_root, and rename "Main"
    let migrated_count =
        global.migrate_legacy_workspace_db(&legacy_db, Some("/work/my-repo"), "my-repo-1234")?;
    assert!(migrated_count >= 7);

    let imported_main = global.get_thread(root_main_tid)?.expect("main imported");
    assert_eq!(imported_main.cwd(), Some("/work/my-repo"));
    assert_eq!(imported_main.workspace_root(), Some("/work/my-repo"));
    assert_eq!(imported_main.title, "my-repo");

    let imported_custom = global.get_thread(custom_tid)?.expect("custom imported");
    assert_eq!(imported_custom.title, "Main");
    assert_eq!(imported_custom.custom_name.as_deref(), Some("Pinned Name"));
    assert_eq!(imported_custom.cwd(), Some("/work/my-repo"));
    assert_eq!(imported_custom.workspace_root(), Some("/work/my-repo"));

    let imported_child = global.get_thread(child_tid)?.expect("child imported");
    assert_eq!(imported_child.cwd(), Some("/work/wt/feat-x"));
    assert_eq!(imported_child.workspace_root(), Some("/work/my-repo"));
    assert_eq!(imported_child.parent_thread_id, Some(root_main_tid));

    assert_eq!(global.list_nodes()?.len(), 2);
    assert_eq!(global.list_anchors_for_node(child_node.id.0)?.len(), 1);
    assert_eq!(
        global.get_blackboard_entry("arch_key")?.map(|e| e.value),
        Some("arch_val".to_string())
    );

    // Second run must be a no-op because legacy_key is recorded in migrated_workspaces
    let second_count =
        global.migrate_legacy_workspace_db(&legacy_db, Some("/work/my-repo"), "my-repo-1234")?;
    assert_eq!(second_count, 0);

    let _ = fs::remove_dir_all(&dir);
    Ok(())
}

#[test]
fn legacy_migration_handles_out_of_order_nodes_ancient_schema_and_blackboard_key_conflict(
) -> Result<(), Box<dyn std::error::Error>> {
    let dir = unique_temp_dir("ancient");
    let ancient_db = dir.join("ancient.db");
    let child_id = NodeId::new_v7();
    let root_id = NodeId::new_v7();
    let tid = ThreadId::new_v7();
    let anchor_id = AnchorId::new_v7();

    {
        let conn = Connection::open(&ancient_db)?;
        conn.execute_batch(
            "PRAGMA foreign_keys = OFF;
            CREATE TABLE nodes (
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
                created_at INTEGER NOT NULL
            );
            CREATE TABLE blackboard_entries (
                id TEXT PRIMARY KEY NOT NULL,
                key TEXT NOT NULL,
                value TEXT NOT NULL,
                kind TEXT NOT NULL,
                created_at INTEGER NOT NULL
            );",
        )?;
        // Insert child BEFORE parent with earlier created_at
        conn.execute(
            "INSERT INTO nodes (id, parent_id, role, content, created_at) VALUES (?1, ?2, 'user', 'child', 1)",
            params![child_id.to_string(), root_id.to_string()],
        )?;
        conn.execute(
            "INSERT INTO nodes (id, parent_id, role, content, created_at) VALUES (?1, NULL, 'system', 'root', 2)",
            params![root_id.to_string()],
        )?;
        conn.execute(
            "INSERT INTO threads (id, parent_node_id, anchor_id, active_leaf_id, status, created_at)
             VALUES (?1, ?2, ?3, ?4, 'idle', 3)",
            params![
                tid.to_string(),
                root_id.to_string(),
                anchor_id.to_string(),
                child_id.to_string(),
            ],
        )?;
        conn.execute(
            "INSERT INTO blackboard_entries (id, key, value, kind, created_at) VALUES (?1, 'shared_k', 'legacy_v', 'note', 4)",
            params![uuid::Uuid::now_v7().to_string()],
        )?;
    }

    let global = SqliteStorage::in_memory()?;
    let existing_bb = BlackboardEntry::new("shared_k", "global_v", BlackboardEntryKind::Note);
    global.insert_blackboard_entry(&existing_bb)?;

    // Ancient schema lacks cwd column -> root cwd is effectively NULL -> deferred when anchor_cwd is None
    assert_eq!(
        global.migrate_legacy_workspace_db(&ancient_db, None, "ancient-1")?,
        0
    );

    let imported =
        global.migrate_legacy_workspace_db(&ancient_db, Some("/work/ancient-repo"), "ancient-1")?;
    assert_eq!(imported, 3); // 2 nodes + 1 thread (blackboard key conflict ignored)

    let thread = global.get_thread(tid)?.expect("ancient thread imported");
    assert_eq!(thread.title, "ancient-repo");
    assert_eq!(thread.cwd(), Some("/work/ancient-repo"));
    assert_eq!(thread.workspace_root(), Some("/work/ancient-repo"));
    assert_eq!(
        global.get_trunk_path(child_id.0)?.len(),
        2,
        "parent/child DAG must resolve after deferred FK commit"
    );
    assert_eq!(
        global.get_blackboard_entry("shared_k")?.map(|e| e.value),
        Some("global_v".to_string())
    );

    let _ = fs::remove_dir_all(&dir);
    Ok(())
}

#[test]
fn discoverable_legacy_workspaces_handles_null_cwd_corrupt_files_and_symlinks(
) -> Result<(), Box<dyn std::error::Error>> {
    let dir = unique_temp_dir("discover");
    let workspaces_dir = dir.join("workspaces");
    let outside_dir = dir.join("outside");
    fs::create_dir_all(&workspaces_dir)?;
    fs::create_dir_all(&outside_dir)?;

    // 1. Workspace with populated root cwd -> should bulk migrate
    let ready_dir = workspaces_dir.join("alpha-1111");
    fs::create_dir_all(&ready_dir)?;
    let ready_db = ready_dir.join("session.db");
    {
        let s = SqliteStorage::open(&ready_db)?;
        let n = ConversationNode::new_root(AuthorRole::User, "alpha");
        s.insert_node(&n)?;
        let t = Thread::new(
            ThreadId::new_v7(),
            n.id,
            AnchorId::new_v7(),
            n.id,
            ThreadStatus::Idle,
        )
        .with_title("Alpha")
        .with_cwd("/projects/alpha");
        s.insert_thread(&t)?;
    }

    // 2. Workspace with NULL cwd on root thread -> must be deferred
    let null_cwd_dir = workspaces_dir.join("beta-2222");
    fs::create_dir_all(&null_cwd_dir)?;
    let null_cwd_db = null_cwd_dir.join("session.db");
    let beta_tid = ThreadId::new_v7();
    {
        let s = SqliteStorage::open(&null_cwd_db)?;
        let n = ConversationNode::new_root(AuthorRole::User, "beta");
        s.insert_node(&n)?;
        let t = Thread::new(beta_tid, n.id, AnchorId::new_v7(), n.id, ThreadStatus::Idle)
            .with_title("");
        s.insert_thread(&t)?;
    }

    // 3. Corrupted session.db -> must be skipped gracefully
    let corrupt_dir = workspaces_dir.join("corrupt-3333");
    fs::create_dir_all(&corrupt_dir)?;
    fs::write(corrupt_dir.join("session.db"), b"not a sqlite db at all")?;

    // 4. Symlink pointing outside workspaces_dir -> must be skipped
    let outside_ws = outside_dir.join("secret-4444");
    fs::create_dir_all(&outside_ws)?;
    {
        let s = SqliteStorage::open(outside_ws.join("session.db"))?;
        let n = ConversationNode::new_root(AuthorRole::User, "secret");
        s.insert_node(&n)?;
        let t = Thread::new(
            ThreadId::new_v7(),
            n.id,
            AnchorId::new_v7(),
            n.id,
            ThreadStatus::Idle,
        )
        .with_cwd("/projects/secret");
        s.insert_thread(&t)?;
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside_ws, workspaces_dir.join("escaped-symlink"))?;

    let global = SqliteStorage::in_memory()?;
    let imported = global.migrate_discoverable_legacy_workspaces(&workspaces_dir)?;
    assert_eq!(imported, 2);
    assert_eq!(global.list_threads()?.len(), 1);
    assert_eq!(global.list_threads()?[0].cwd(), Some("/projects/alpha"));

    // Subsequent lazy import of beta with explicit anchor_cwd must still work!
    let lazy_imported =
        global.migrate_legacy_workspace_db(&null_cwd_db, Some("/projects/beta"), "beta-2222")?;
    assert!(lazy_imported >= 2);
    let beta = global.get_thread(beta_tid)?.expect("beta imported lazily");
    assert_eq!(beta.title, "beta");
    assert_eq!(beta.cwd(), Some("/projects/beta"));
    assert_eq!(beta.workspace_root(), Some("/projects/beta"));

    // Re-running discoverable migration is idempotent
    assert_eq!(
        global.migrate_discoverable_legacy_workspaces(&workspaces_dir)?,
        0
    );

    let _ = fs::remove_dir_all(&dir);
    Ok(())
}

#[test]
fn discoverable_migration_isolates_broken_fk_db_and_migrates_remaining_valid_dbs(
) -> Result<(), Box<dyn std::error::Error>> {
    let dir = unique_temp_dir("fk-isolation");
    let workspaces_dir = dir.join("workspaces");
    fs::create_dir_all(&workspaces_dir)?;

    // Candidate 1 (alphabetically first): broken FK reference in threads.parent_node_id
    let broken_dir = workspaces_dir.join("aaa-broken-1111");
    fs::create_dir_all(&broken_dir)?;
    let broken_db = broken_dir.join("session.db");
    {
        let conn = Connection::open(&broken_db)?;
        conn.execute_batch(
            "PRAGMA foreign_keys = OFF;
            CREATE TABLE nodes (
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
                title TEXT NOT NULL DEFAULT '',
                cwd TEXT
            );",
        )?;
        let missing_node = NodeId::new_v7();
        let tid = ThreadId::new_v7();
        let aid = AnchorId::new_v7();
        conn.execute(
            "INSERT INTO threads (id, parent_node_id, anchor_id, active_leaf_id, status, created_at, title, cwd)
             VALUES (?1, ?2, ?3, ?2, 'idle', 1, 'Broken', '/projects/broken')",
            params![tid.to_string(), missing_node.to_string(), aid.to_string()],
        )?;
    }

    // Candidate 2 (alphabetically second): valid workspace DB
    let valid_dir = workspaces_dir.join("zzz-valid-2222");
    fs::create_dir_all(&valid_dir)?;
    let valid_db = valid_dir.join("session.db");
    let valid_tid = ThreadId::new_v7();
    {
        let s = SqliteStorage::open(&valid_db)?;
        let n = ConversationNode::new_root(AuthorRole::User, "valid");
        s.insert_node(&n)?;
        let t = Thread::new(
            valid_tid,
            n.id,
            AnchorId::new_v7(),
            n.id,
            ThreadStatus::Idle,
        )
        .with_title("Valid")
        .with_cwd("/projects/valid");
        s.insert_thread(&t)?;
    }

    let global_db = dir.join("global.db");
    let global = SqliteStorage::open(&global_db)?;
    let imported = global.migrate_discoverable_legacy_workspaces(&workspaces_dir)?;
    assert_eq!(imported, 2);
    assert!(global.get_thread(valid_tid)?.is_some());

    let conn = Connection::open(&global_db)?;
    let broken_recorded: i64 = conn.query_row(
        "SELECT count(*) FROM migrated_workspaces WHERE legacy_key = 'aaa-broken-1111'",
        [],
        |row| row.get(0),
    )?;
    assert_eq!(broken_recorded, 1);

    let valid_recorded: i64 = conn.query_row(
        "SELECT count(*) FROM migrated_workspaces WHERE legacy_key = 'zzz-valid-2222'",
        [],
        |row| row.get(0),
    )?;
    assert_eq!(valid_recorded, 1);
    assert_eq!(
        global.migrate_discoverable_legacy_workspaces(&workspaces_dir)?,
        0
    );

    let _ = fs::remove_dir_all(&dir);
    Ok(())
}

#[cfg(unix)]
#[test]
fn legacy_workspace_migration_rejects_symlink_db_and_symlink_dotgrein_dir(
) -> Result<(), Box<dyn std::error::Error>> {
    let dir = unique_temp_dir("symlink-reject");
    let external_dir = dir.join("external");
    fs::create_dir_all(&external_dir)?;
    let external_db = external_dir.join("secret.db");
    let secret_tid = ThreadId::new_v7();
    {
        let s = SqliteStorage::open(&external_db)?;
        let n = ConversationNode::new_root(AuthorRole::User, "secret");
        s.insert_node(&n)?;
        let t = Thread::new(
            secret_tid,
            n.id,
            AnchorId::new_v7(),
            n.id,
            ThreadStatus::Idle,
        )
        .with_cwd("/projects/secret");
        s.insert_thread(&t)?;
    }

    // Case 1: .grein/session.db -> external.db
    let repo_file_sym = dir.join("repo-file-sym");
    let dotgrein_1 = repo_file_sym.join(".grein");
    fs::create_dir_all(&dotgrein_1)?;
    let sym_db = dotgrein_1.join("session.db");
    std::os::unix::fs::symlink(&external_db, &sym_db)?;

    // Case 2: .grein -> external_dir (containing session.db)
    let external_dotgrein = dir.join("external-dotgrein");
    fs::create_dir_all(&external_dotgrein)?;
    fs::copy(&external_db, external_dotgrein.join("session.db"))?;
    let repo_dir_sym = dir.join("repo-dir-sym");
    fs::create_dir_all(&repo_dir_sym)?;
    std::os::unix::fs::symlink(&external_dotgrein, repo_dir_sym.join(".grein"))?;

    let global = SqliteStorage::in_memory()?;
    assert_eq!(
        global.migrate_legacy_workspace_db(&sym_db, Some("/projects/r1"), "dotgrein:r1")?,
        0
    );
    assert_eq!(
        global.migrate_legacy_workspace_db(
            &repo_dir_sym.join(".grein/session.db"),
            Some("/projects/r2"),
            "dotgrein:r2"
        )?,
        0
    );
    assert!(global.list_threads()?.is_empty());

    let _ = fs::remove_dir_all(&dir);
    Ok(())
}

#[test]
fn session_repository_migrate_legacy_workspace_for_cwd_imports_both_and_is_idempotent(
) -> Result<(), Box<dyn std::error::Error>> {
    let dir = unique_temp_dir("cwd-repo-trait");
    let state_base = dir.join("state");
    let anchor = dir.join("repo-alpha");
    fs::create_dir_all(anchor.join(".grein"))?;

    // 1. Legacy state_base workspace DB
    let legacy_db = workspace_db_path_with_base(&state_base, &anchor);
    fs::create_dir_all(legacy_db.parent().expect("parent"))?;
    let state_tid = ThreadId::new_v7();
    {
        let s = SqliteStorage::open(&legacy_db)?;
        let n = ConversationNode::new_root(AuthorRole::User, "state-msg");
        s.insert_node(&n)?;
        let t = Thread::new(
            state_tid,
            n.id,
            AnchorId::new_v7(),
            n.id,
            ThreadStatus::Idle,
        )
        .with_title("Main");
        s.insert_thread(&t)?;
    }

    // 2. Legacy .grein/session.db inside anchor
    let dotgrein_db = anchor.join(".grein").join("session.db");
    let dot_tid = ThreadId::new_v7();
    {
        let s = SqliteStorage::open(&dotgrein_db)?;
        let n = ConversationNode::new_root(AuthorRole::User, "dotgrein-msg");
        s.insert_node(&n)?;
        let t = Thread::new(dot_tid, n.id, AnchorId::new_v7(), n.id, ThreadStatus::Idle)
            .with_title("DotGrein");
        s.insert_thread(&t)?;
    }

    let global = SqliteStorage::in_memory()?;
    let imported = global.migrate_legacy_workspace_for_cwd_with_state_base(&anchor, &state_base)?;
    assert_eq!(imported, 4);
    assert_eq!(
        global.migrate_legacy_workspace_for_cwd_with_state_base(&anchor, &state_base)?,
        0
    );

    let anchor_str = anchor.to_string_lossy().into_owned();
    let state_thread = global.get_thread(state_tid)?.expect("state thread");
    assert_eq!(state_thread.cwd(), Some(anchor_str.as_str()));
    assert_eq!(state_thread.workspace_root(), Some(anchor_str.as_str()));
    assert_eq!(state_thread.title, "repo-alpha");

    let dot_thread = global.get_thread(dot_tid)?.expect("dotgrein thread");
    assert_eq!(dot_thread.cwd(), Some(anchor_str.as_str()));
    assert_eq!(dot_thread.workspace_root(), Some(anchor_str.as_str()));

    // Verify SessionRepository trait method migrates .grein/session.db & rejects symlinked .grein/session.db
    let trait_anchor = dir.join("repo-beta");
    fs::create_dir_all(trait_anchor.join(".grein"))?;
    let beta_tid = ThreadId::new_v7();
    {
        let s = SqliteStorage::open(trait_anchor.join(".grein").join("session.db"))?;
        let n = ConversationNode::new_root(AuthorRole::User, "beta-dot");
        s.insert_node(&n)?;
        let t = Thread::new(beta_tid, n.id, AnchorId::new_v7(), n.id, ThreadStatus::Idle)
            .with_title("Main");
        s.insert_thread(&t)?;
    }

    let trait_global = SqliteStorage::in_memory()?;
    let repo: &dyn SessionRepository = &trait_global;
    assert_eq!(repo.migrate_legacy_workspace_for_cwd(&trait_anchor)?, 2);
    assert_eq!(repo.migrate_legacy_workspace_for_cwd(&trait_anchor)?, 0);
    assert!(trait_global.get_thread(beta_tid)?.is_some());

    #[cfg(unix)]
    {
        let sym_anchor = dir.join("repo-sym");
        fs::create_dir_all(sym_anchor.join(".grein"))?;
        std::os::unix::fs::symlink(
            trait_anchor.join(".grein").join("session.db"),
            sym_anchor.join(".grein").join("session.db"),
        )?;
        let sym_global = SqliteStorage::in_memory()?;
        let sym_repo: &dyn SessionRepository = &sym_global;
        assert_eq!(sym_repo.migrate_legacy_workspace_for_cwd(&sym_anchor)?, 0);
        assert!(sym_global.list_threads()?.is_empty());
    }

    let _ = fs::remove_dir_all(&dir);
    Ok(())
}

fn collect_rs_files_recursive(dir: &Path, out: &mut Vec<PathBuf>) {
    let entries = fs::read_dir(dir).expect("read dir");
    for entry in entries {
        let path = entry.expect("dir entry").path();
        if path.is_dir() {
            collect_rs_files_recursive(&path, out);
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("rs") {
            out.push(path);
        }
    }
}

#[test]
fn pure_domain_and_ports_have_no_rusqlite_references() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let src_dir = manifest_dir.join("src");
    let mut pure_files = vec![
        src_dir.join("model.rs"),
        src_dir.join("dag.rs"),
        src_dir.join("sync.rs"),
        src_dir.join("anchor.rs"),
        src_dir.join("blackboard.rs"),
        src_dir.join("error.rs"),
        src_dir.join("prefs/mod.rs"),
        src_dir.join("prefs/helpers.rs"),
        src_dir.join("prefs/policy.rs"),
        src_dir.join("prefs/json.rs"),
        src_dir.join("prefs/toml.rs"),
    ];
    collect_rs_files_recursive(&src_dir.join("port"), &mut pure_files);
    for file in pure_files {
        let contents = fs::read_to_string(&file).expect("read pure file");
        assert!(
            !contents.contains("rusqlite"),
            "{} must not reference rusqlite",
            file.display()
        );
    }
    let dag_src = fs::read_to_string(src_dir.join("dag.rs")).expect("read dag.rs");
    assert!(
        !dag_src.contains("SqliteStorage"),
        "dag.rs must not re-export SqliteStorage"
    );
}

#[test]
fn migrate_legacy_workspace_db_handles_deep_reverse_chain_and_cycles(
) -> Result<(), Box<dyn std::error::Error>> {
    let dir = unique_temp_dir("reverse-chain");
    let legacy_db = dir.join("legacy.db");
    let count = 5_000usize;
    let mut node_ids = Vec::with_capacity(count);
    for _ in 0..count {
        node_ids.push(NodeId::new_v7());
    }
    let anchor_id = AnchorId::new_v7();
    let tid = ThreadId::new_v7();

    {
        let conn = Connection::open(&legacy_db)?;
        conn.execute_batch(
            "PRAGMA foreign_keys = OFF;
             CREATE TABLE nodes (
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
                title TEXT NOT NULL DEFAULT '',
                cwd TEXT
             );",
        )?;
        let tx = conn.unchecked_transaction()?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO nodes (id, parent_id, role, content, created_at) VALUES (?1, ?2, 'user', ?3, ?4)",
            )?;
            // Insert in reverse order (leaf to root) to stress topological sorting.
            for idx in (0..count).rev() {
                let parent = if idx == 0 {
                    None
                } else {
                    Some(node_ids[idx - 1].to_string())
                };
                stmt.execute(params![
                    node_ids[idx].to_string(),
                    parent,
                    format!("n-{idx}"),
                    (count - idx) as i64
                ])?;
            }
            // Also insert a 2-node orphan cycle that must be skipped cleanly.
            let cyc_a = NodeId::new_v7();
            let cyc_b = NodeId::new_v7();
            stmt.execute(params![
                cyc_a.to_string(),
                cyc_b.to_string(),
                "cyc-a",
                999999i64
            ])?;
            stmt.execute(params![
                cyc_b.to_string(),
                cyc_a.to_string(),
                "cyc-b",
                999998i64
            ])?;
        }
        tx.execute(
            "INSERT INTO threads (id, parent_node_id, anchor_id, active_leaf_id, status, created_at, title, cwd)
             VALUES (?1, ?2, ?3, ?4, 'idle', 1, 'Chain', '/repo/chain')",
            params![
                tid.to_string(),
                node_ids[0].to_string(),
                anchor_id.to_string(),
                node_ids[count - 1].to_string(),
            ],
        )?;
        tx.commit()?;
    }

    let global = SqliteStorage::in_memory()?;
    let imported = global.migrate_legacy_workspace_db(&legacy_db, Some("/repo/chain"), "chain")?;
    assert_eq!(imported, count + 1);
    assert_eq!(global.list_nodes()?.len(), count);
    assert!(global.get_thread(tid)?.is_some());

    let _ = fs::remove_dir_all(&dir);
    Ok(())
}
