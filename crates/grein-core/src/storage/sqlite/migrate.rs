use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::{params, Connection, OpenFlags, TransactionBehavior};

use crate::error::{CoreError, Result};
use crate::remote_group::RemoteGroupTarget;

use super::SqliteStorage;

struct LegacyNodeRow {
    id: String,
    parent_id: Option<String>,
    role: String,
    content: String,
    created_at: i64,
}

struct LegacyAnchorRow {
    id: String,
    level: i64,
    title: String,
    slug: String,
    line_number: i64,
    created_at: i64,
}

struct LegacyNodeAnchorRow {
    node_id: String,
    anchor_id: String,
}

struct LegacyThreadRow {
    id: String,
    parent_node_id: String,
    anchor_id: String,
    active_leaf_id: String,
    status: String,
    created_at: i64,
    title: String,
    acp_session_id: Option<String>,
    merged: i64,
    parent_thread_id: Option<String>,
    kind: String,
    cwd: Option<String>,
    custom_name: Option<String>,
    agent_provider: Option<String>,
    workspace_root: Option<String>,
    profile_id: Option<String>,
    remote_target_json: Option<String>,
}

impl LegacyThreadRow {
    fn is_root(&self) -> bool {
        self.parent_thread_id
            .as_deref()
            .map(str::trim)
            .is_none_or(str::is_empty)
    }
}

struct LegacyBlackboardRow {
    id: String,
    key: String,
    value: String,
    kind: String,
    created_at: i64,
}

struct LegacySnapshot {
    nodes: Vec<LegacyNodeRow>,
    anchors: Vec<LegacyAnchorRow>,
    node_anchors: Vec<LegacyNodeAnchorRow>,
    threads: Vec<LegacyThreadRow>,
    blackboard_entries: Vec<LegacyBlackboardRow>,
}

fn col_or_default(cols: &HashSet<String>, col: &str, default_sql: &str) -> String {
    if cols.contains(col) {
        col.to_string()
    } else {
        format!("{default_sql} AS {col}")
    }
}

fn list_table_names(conn: &Connection) -> rusqlite::Result<HashSet<String>> {
    let mut stmt = conn.prepare("SELECT name FROM sqlite_master WHERE type = 'table'")?;
    let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
    let mut tables = HashSet::new();
    for r in rows {
        tables.insert(r?);
    }
    Ok(tables)
}

fn table_columns(conn: &Connection, table: &str) -> rusqlite::Result<HashSet<String>> {
    let sql = format!("PRAGMA table_info({table})");
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], |row| row.get::<_, String>(1))?;
    let mut cols = HashSet::new();
    for r in rows {
        cols.insert(r?);
    }
    Ok(cols)
}

fn read_legacy_snapshot(legacy_db_path: &Path) -> rusqlite::Result<Option<LegacySnapshot>> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let mut conn = Connection::open_with_flags(legacy_db_path, flags)?;
    conn.execute_batch("PRAGMA busy_timeout = 5000;")?;
    let tx = conn.transaction()?;
    let tables = list_table_names(&tx)?;
    if !tables.contains("nodes") || !tables.contains("threads") {
        tx.commit()?;
        return Ok(None);
    }

    let node_cols = table_columns(&tx, "nodes")?;
    let thread_cols = table_columns(&tx, "threads")?;
    for req in ["id", "parent_id", "role", "content", "created_at"] {
        if !node_cols.contains(req) {
            tx.commit()?;
            return Ok(None);
        }
    }
    for req in [
        "id",
        "parent_node_id",
        "anchor_id",
        "active_leaf_id",
        "status",
        "created_at",
    ] {
        if !thread_cols.contains(req) {
            tx.commit()?;
            return Ok(None);
        }
    }

    let nodes = {
        let mut nodes_stmt = tx.prepare(
            "SELECT id, parent_id, role, content, created_at
             FROM nodes ORDER BY created_at ASC, rowid ASC",
        )?;
        let rows = nodes_stmt
            .query_map([], |row| {
                Ok(LegacyNodeRow {
                    id: row.get(0)?,
                    parent_id: row.get(1)?,
                    role: row.get(2)?,
                    content: row.get(3)?,
                    created_at: row.get(4)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows
    };

    let anchors = if tables.contains("anchors") {
        let mut stmt = tx.prepare(
            "SELECT id, level, title, slug, line_number, created_at
             FROM anchors ORDER BY created_at ASC, rowid ASC",
        )?;
        let rows = stmt
            .query_map([], |row| {
                Ok(LegacyAnchorRow {
                    id: row.get(0)?,
                    level: row.get(1)?,
                    title: row.get(2)?,
                    slug: row.get(3)?,
                    line_number: row.get(4)?,
                    created_at: row.get(5)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows
    } else {
        Vec::new()
    };

    let node_anchors = if tables.contains("node_anchors") {
        let mut stmt = tx.prepare("SELECT node_id, anchor_id FROM node_anchors")?;
        let rows = stmt
            .query_map([], |row| {
                Ok(LegacyNodeAnchorRow {
                    node_id: row.get(0)?,
                    anchor_id: row.get(1)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows
    } else {
        Vec::new()
    };

    let threads_sql = format!(
        "SELECT id, parent_node_id, anchor_id, active_leaf_id, status, created_at, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}
         FROM threads ORDER BY created_at ASC, rowid ASC",
        col_or_default(&thread_cols, "title", "''"),
        col_or_default(&thread_cols, "acp_session_id", "NULL"),
        col_or_default(&thread_cols, "merged", "0"),
        col_or_default(&thread_cols, "parent_thread_id", "NULL"),
        col_or_default(&thread_cols, "kind", "'agent'"),
        col_or_default(&thread_cols, "cwd", "NULL"),
        col_or_default(&thread_cols, "custom_name", "NULL"),
        col_or_default(&thread_cols, "agent_provider", "NULL"),
        col_or_default(&thread_cols, "workspace_root", "NULL"),
        col_or_default(&thread_cols, "profile_id", "NULL"),
        col_or_default(&thread_cols, "remote_target_json", "NULL"),
    );
    let threads = {
        let mut threads_stmt = tx.prepare(&threads_sql)?;
        let rows = threads_stmt
            .query_map([], |row| {
                Ok(LegacyThreadRow {
                    id: row.get(0)?,
                    parent_node_id: row.get(1)?,
                    anchor_id: row.get(2)?,
                    active_leaf_id: row.get(3)?,
                    status: row.get(4)?,
                    created_at: row.get(5)?,
                    title: row.get::<_, Option<String>>(6)?.unwrap_or_default(),
                    acp_session_id: row.get(7)?,
                    merged: row.get::<_, Option<i64>>(8)?.unwrap_or(0),
                    parent_thread_id: row.get(9)?,
                    kind: row
                        .get::<_, Option<String>>(10)?
                        .unwrap_or_else(|| "agent".to_string()),
                    cwd: row.get(11)?,
                    custom_name: row.get(12)?,
                    agent_provider: row.get(13)?,
                    workspace_root: row.get(14)?,
                    profile_id: row.get(15)?,
                    remote_target_json: row.get(16)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows
    };

    let blackboard_entries = if tables.contains("blackboard_entries") {
        let mut stmt = tx.prepare(
            "SELECT id, key, value, kind, created_at
             FROM blackboard_entries ORDER BY created_at ASC, rowid ASC",
        )?;
        let rows = stmt
            .query_map([], |row| {
                Ok(LegacyBlackboardRow {
                    id: row.get(0)?,
                    key: row.get(1)?,
                    value: row.get(2)?,
                    kind: row.get(3)?,
                    created_at: row.get(4)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows
    } else {
        Vec::new()
    };

    tx.commit()?;
    Ok(Some(LegacySnapshot {
        nodes,
        anchors,
        node_anchors,
        threads,
        blackboard_entries,
    }))
}

fn anchor_basename(anchor: &str) -> &str {
    Path::new(anchor)
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(anchor)
}

pub(crate) fn is_safe_regular_file_no_symlinks(path: &Path) -> bool {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            let Ok(parent_meta) = fs::symlink_metadata(parent) else {
                return false;
            };
            if parent_meta.file_type().is_symlink() || !parent_meta.file_type().is_dir() {
                return false;
            }
        }
    }
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if (meta.mode() & 0o170_000) != 0o100_000 {
            return false;
        }
    }
    true
}

fn is_safe_child_path(path: &Path, canon_base: &Path, expect_dir: bool) -> Option<PathBuf> {
    let meta = fs::symlink_metadata(path).ok()?;
    let canon = if meta.file_type().is_symlink() {
        let resolved = fs::canonicalize(path).ok()?;
        if !resolved.starts_with(canon_base) {
            return None;
        }
        resolved
    } else {
        path.to_path_buf()
    };
    let ok = if expect_dir {
        canon.is_dir()
    } else {
        canon.is_file()
    };
    ok.then_some(canon)
}

fn read_shadow_anchor(dir: &Path, canon_base: &Path) -> Option<String> {
    let meta_path = is_safe_child_path(&dir.join(".grein-workspace.json"), canon_base, false)?;
    let bytes = fs::read(meta_path).ok()?;
    let val: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    val.get("primary_root")?
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

impl SqliteStorage {
    pub fn migrate_legacy_workspace_db(
        &self,
        legacy_db_path: &Path,
        anchor_cwd: Option<&str>,
        legacy_key: &str,
    ) -> Result<usize> {
        if !is_safe_regular_file_no_symlinks(legacy_db_path) {
            return Ok(0);
        }

        let mut snapshot = match read_legacy_snapshot(legacy_db_path) {
            Ok(Some(snap)) => snap,
            Ok(None) => {
                tracing::warn!(
                    path = %legacy_db_path.display(),
                    "skipping legacy workspace db without nodes/threads schema"
                );
                return Ok(0);
            }
            Err(err) => {
                tracing::warn!(
                    path = %legacy_db_path.display(),
                    error = %err,
                    "skipping unreadable or corrupted legacy workspace db"
                );
                return Ok(0);
            }
        };

        if anchor_cwd.is_none()
            && snapshot
                .threads
                .iter()
                .any(|t| t.is_root() && t.cwd.is_none() && t.remote_target_json.is_none())
        {
            return Ok(0);
        }

        if let Some(anchor) = anchor_cwd {
            let basename = anchor_basename(anchor);
            for thread in &mut snapshot.threads {
                if thread.remote_target_json.is_some() {
                    continue;
                }
                if thread.is_root() {
                    if thread.cwd.is_none() {
                        thread.cwd = Some(anchor.to_string());
                        thread.workspace_root = Some(anchor.to_string());
                    }
                    if thread.custom_name.is_none()
                        && (thread.title.trim().is_empty() || thread.title == "Main")
                    {
                        thread.title = basename.to_string();
                    }
                }
                if thread.workspace_root.is_none() {
                    thread.workspace_root = Some(anchor.to_string());
                }
            }
        }

        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let already_migrated: i64 = tx.query_row(
            "SELECT count(*) FROM migrated_workspaces WHERE legacy_key = ?1",
            params![legacy_key],
            |row| row.get(0),
        )?;
        if already_migrated > 0 {
            return Ok(0);
        }

        let mut valid_nodes: HashSet<String> = {
            let mut stmt = tx.prepare("SELECT id FROM nodes")?;
            let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
            let mut set = HashSet::new();
            for row in rows {
                set.insert(row?);
            }
            set
        };
        let mut valid_anchors: HashSet<String> = {
            let mut stmt = tx.prepare("SELECT id FROM anchors")?;
            let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
            let mut set = HashSet::new();
            for row in rows {
                set.insert(row?);
            }
            set
        };

        let mut valid_snapshot_nodes = Vec::with_capacity(snapshot.nodes.len());
        let mut queue = VecDeque::new();
        let mut children_by_parent: HashMap<&str, Vec<usize>> = HashMap::new();
        let mut enqueued = vec![false; snapshot.nodes.len()];

        for (idx, node) in snapshot.nodes.iter().enumerate() {
            let parent_ready = node
                .parent_id
                .as_deref()
                .is_none_or(|pid| valid_nodes.contains(pid));
            if parent_ready {
                enqueued[idx] = true;
                queue.push_back(idx);
            } else if let Some(pid) = node.parent_id.as_deref() {
                children_by_parent.entry(pid).or_default().push(idx);
            }
        }

        while let Some(idx) = queue.pop_front() {
            let node = &snapshot.nodes[idx];
            valid_nodes.insert(node.id.clone());
            valid_snapshot_nodes.push(node);
            if let Some(children) = children_by_parent.remove(node.id.as_str()) {
                for child_idx in children {
                    if !enqueued[child_idx] {
                        enqueued[child_idx] = true;
                        queue.push_back(child_idx);
                    }
                }
            }
        }

        let mut skipped_orphans = 0usize;
        for (idx, orphan) in snapshot.nodes.iter().enumerate() {
            if !enqueued[idx] {
                skipped_orphans += 1;
                tracing::warn!(
                    node_id = %orphan.id,
                    parent_id = ?orphan.parent_id,
                    "skipping orphan legacy node with missing parent"
                );
            }
        }

        tx.execute_batch("PRAGMA defer_foreign_keys = ON;")?;

        let mut inserted = 0usize;
        {
            let mut stmt = tx.prepare(
                "INSERT OR IGNORE INTO nodes (id, parent_id, role, content, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            )?;
            for node in &valid_snapshot_nodes {
                inserted += stmt.execute(params![
                    node.id,
                    node.parent_id,
                    node.role,
                    node.content,
                    node.created_at,
                ])?;
            }
        }

        {
            let mut stmt = tx.prepare(
                "INSERT OR IGNORE INTO anchors (id, level, title, slug, line_number, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )?;
            for anchor in &snapshot.anchors {
                valid_anchors.insert(anchor.id.clone());
                inserted += stmt.execute(params![
                    anchor.id,
                    anchor.level,
                    anchor.title,
                    anchor.slug,
                    anchor.line_number,
                    anchor.created_at,
                ])?;
            }
        }

        {
            let mut stmt = tx.prepare(
                "INSERT OR IGNORE INTO node_anchors (node_id, anchor_id) VALUES (?1, ?2)",
            )?;
            for link in &snapshot.node_anchors {
                if !valid_nodes.contains(&link.node_id) || !valid_anchors.contains(&link.anchor_id)
                {
                    skipped_orphans += 1;
                    tracing::warn!(
                        node_id = %link.node_id,
                        anchor_id = %link.anchor_id,
                        "skipping orphan legacy node_anchor row"
                    );
                    continue;
                }
                inserted += stmt.execute(params![link.node_id, link.anchor_id])?;
            }
        }

        {
            let mut stmt = tx.prepare(
                "INSERT OR IGNORE INTO threads (
                    id, parent_node_id, anchor_id, active_leaf_id, status, created_at,
                    title, acp_session_id, merged, parent_thread_id, kind, cwd,
                    custom_name, agent_provider, workspace_root, profile_id, remote_target_json
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
            )?;
            for thread in &snapshot.threads {
                if !valid_nodes.contains(&thread.parent_node_id)
                    || !valid_nodes.contains(&thread.active_leaf_id)
                {
                    skipped_orphans += 1;
                    tracing::warn!(
                        thread_id = %thread.id,
                        parent_node_id = %thread.parent_node_id,
                        active_leaf_id = %thread.active_leaf_id,
                        "skipping orphan legacy thread row"
                    );
                    continue;
                }
                if let Some(raw_remote) = thread.remote_target_json.as_deref() {
                    if !thread.kind.eq_ignore_ascii_case("group") {
                        return Err(CoreError::Validation(format!(
                            "remote_target_json is only permitted on group threads, found {}",
                            thread.kind
                        )));
                    }
                    RemoteGroupTarget::from_persisted_json(raw_remote)?;
                }
                inserted += stmt.execute(params![
                    thread.id,
                    thread.parent_node_id,
                    thread.anchor_id,
                    thread.active_leaf_id,
                    thread.status,
                    thread.created_at,
                    thread.title,
                    thread.acp_session_id,
                    thread.merged,
                    thread.parent_thread_id,
                    thread.kind,
                    thread.cwd,
                    thread.custom_name,
                    thread.agent_provider,
                    thread.workspace_root,
                    thread.profile_id,
                    thread.remote_target_json,
                ])?;
            }
        }

        {
            let mut stmt = tx.prepare(
                "INSERT OR IGNORE INTO blackboard_entries (id, key, value, kind, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            )?;
            for entry in &snapshot.blackboard_entries {
                inserted += stmt.execute(params![
                    entry.id,
                    entry.key,
                    entry.value,
                    entry.kind,
                    entry.created_at,
                ])?;
            }
        }

        if skipped_orphans > 0 && inserted == 0 {
            tracing::warn!(
                legacy_key = %legacy_key,
                path = %legacy_db_path.display(),
                skipped_orphans,
                "recording orphan-only legacy workspace db as migrated to avoid rescanning"
            );
        }

        let now = chrono::Utc::now().to_rfc3339();
        tx.execute(
            "INSERT OR IGNORE INTO migrated_workspaces (legacy_key, source_path, migrated_at)
             VALUES (?1, ?2, ?3)",
            params![legacy_key, legacy_db_path.to_string_lossy().as_ref(), now],
        )?;

        tx.commit()?;
        Ok(inserted)
    }

    pub fn migrate_discoverable_legacy_workspaces(&self, workspaces_dir: &Path) -> Result<usize> {
        if !workspaces_dir.is_dir() {
            return Ok(0);
        }
        let canon_base =
            fs::canonicalize(workspaces_dir).map_err(|e| CoreError::Storage(e.to_string()))?;

        let mut candidates = Vec::new();
        let entries =
            fs::read_dir(workspaces_dir).map_err(|e| CoreError::Storage(e.to_string()))?;
        for entry in entries {
            let entry = match entry {
                Ok(e) => e,
                Err(_) => continue,
            };
            let dir_path = entry.path();
            let Some(safe_dir) = is_safe_child_path(&dir_path, &canon_base, true) else {
                continue;
            };
            let db_path = safe_dir.join("session.db");
            let Some(safe_db) = is_safe_child_path(&db_path, &canon_base, false) else {
                continue;
            };
            let legacy_key = entry.file_name().to_string_lossy().into_owned();
            let shadow_anchor = read_shadow_anchor(&safe_dir, &canon_base);
            candidates.push((legacy_key, safe_db, shadow_anchor));
        }
        candidates.sort_by(|a, b| a.0.cmp(&b.0));

        let mut total = 0usize;
        for (legacy_key, db_path, shadow_anchor) in candidates {
            match self.migrate_legacy_workspace_db(&db_path, shadow_anchor.as_deref(), &legacy_key)
            {
                Ok(count) => total += count,
                Err(err) => {
                    tracing::warn!(
                        legacy_key = %legacy_key,
                        path = %db_path.display(),
                        error = %err,
                        "skipping legacy workspace db after migration failure"
                    );
                }
            }
        }
        Ok(total)
    }

    pub fn migrate_legacy_workspace_for_cwd(&self, anchor: &Path) -> Result<usize> {
        let state_base = crate::paths::state_base_dir();
        self.migrate_legacy_workspace_for_cwd_with_state_base(anchor, &state_base)
    }

    pub fn migrate_legacy_workspace_for_cwd_with_state_base(
        &self,
        anchor: &Path,
        state_base: &Path,
    ) -> Result<usize> {
        let legacy_key = crate::paths::WorkspaceKey::from_anchor(anchor).dir_name();
        let anchor_str = anchor.to_string_lossy();
        let legacy_db = crate::paths::workspace_db_path_with_base(state_base, anchor);
        let dotgrein_db = anchor.join(".grein").join("session.db");
        let dotgrein_key = format!("dotgrein:{legacy_key}");

        let mut total = 0usize;
        for (db_path, key) in [(legacy_db, legacy_key), (dotgrein_db, dotgrein_key)] {
            match self.migrate_legacy_workspace_db(&db_path, Some(&anchor_str), &key) {
                Ok(count) => total += count,
                Err(err) => {
                    tracing::warn!(
                        legacy_key = %key,
                        path = %db_path.display(),
                        error = %err,
                        "skipping legacy workspace db for cwd after migration failure"
                    );
                }
            }
        }
        Ok(total)
    }
}
