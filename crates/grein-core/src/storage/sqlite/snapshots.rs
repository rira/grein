use rusqlite::{params, Connection, TransactionBehavior};
use uuid::Uuid;

use crate::error::{CoreError, Result};
use crate::model::{NodeId, SnapshotId, ThreadId};
use crate::port::dto::{SnapshotBackend, SnapshotTrigger, WorkspaceSnapshot};

use super::{conversion_error, parse_uuid, SqliteStorage};

const MAX_LIST_SNAPSHOTS_LIMIT: i64 = 5_000;

const SNAPSHOT_COLUMNS: &str = "id, thread_id, node_id, turn_id, tool_call_id, tool_name, \
    trigger, label, workspace_root, worktree_path, backend, git_ref, commit_oid, tree_oid, \
    base_head_oid, base_branch, shadow_path, files_changed, insertions, deletions, pinned, \
    created_at_ms";

fn usize_to_i64(value: usize, field: &str) -> Result<i64> {
    i64::try_from(value)
        .map_err(|_| CoreError::Validation(format!("{field} exceeds i64::MAX: {value}")))
}

fn i64_to_usize(idx: usize, value: i64) -> Result<usize> {
    usize::try_from(value).map_err(|e| conversion_error(idx, e))
}

fn thread_exists(conn: &Connection, thread_id: &ThreadId) -> Result<bool> {
    let count: i64 = conn.query_row(
        "SELECT count(*) FROM threads WHERE id = ?1",
        params![thread_id.to_string()],
        |row| row.get(0),
    )?;
    Ok(count > 0)
}

fn node_exists(conn: &Connection, node_id: &Uuid) -> Result<bool> {
    let count: i64 = conn.query_row(
        "SELECT count(*) FROM nodes WHERE id = ?1",
        params![node_id.to_string()],
        |row| row.get(0),
    )?;
    Ok(count > 0)
}

fn snapshot_from_row(row: &rusqlite::Row<'_>) -> Result<WorkspaceSnapshot> {
    let id_str: String = row.get(0)?;
    let thread_id_str: String = row.get(1)?;
    let node_id_str: Option<String> = row.get(2)?;
    let turn_id: Option<String> = row.get(3)?;
    let tool_call_id: Option<String> = row.get(4)?;
    let tool_name: Option<String> = row.get(5)?;
    let trigger_str: String = row.get(6)?;
    let label: Option<String> = row.get(7)?;
    let workspace_root: String = row.get(8)?;
    let worktree_path: String = row.get(9)?;
    let backend_str: String = row.get(10)?;
    let git_ref: Option<String> = row.get(11)?;
    let commit_oid: Option<String> = row.get(12)?;
    let tree_oid: Option<String> = row.get(13)?;
    let base_head_oid: Option<String> = row.get(14)?;
    let base_branch: Option<String> = row.get(15)?;
    let shadow_path: Option<String> = row.get(16)?;
    let files_changed_raw: i64 = row.get(17)?;
    let insertions_raw: i64 = row.get(18)?;
    let deletions_raw: i64 = row.get(19)?;
    let pinned_raw: i64 = row.get(20)?;
    let created_at_ms: i64 = row.get(21)?;

    let id = SnapshotId(parse_uuid(0, &id_str)?);
    let thread_id = ThreadId(parse_uuid(1, &thread_id_str)?);
    let node_id = match node_id_str {
        Some(s) if !s.trim().is_empty() => Some(NodeId(parse_uuid(2, s.trim())?)),
        _ => None,
    };
    let trigger: SnapshotTrigger = trigger_str.parse()?;
    let backend: SnapshotBackend = backend_str.parse()?;
    let files_changed = i64_to_usize(17, files_changed_raw)?;
    let insertions = i64_to_usize(18, insertions_raw)?;
    let deletions = i64_to_usize(19, deletions_raw)?;

    Ok(WorkspaceSnapshot {
        id,
        thread_id,
        node_id,
        turn_id,
        tool_call_id,
        tool_name,
        trigger,
        label,
        workspace_root,
        worktree_path,
        backend,
        git_ref,
        commit_oid,
        tree_oid,
        base_head_oid,
        base_branch,
        shadow_path,
        files_changed,
        insertions,
        deletions,
        pinned: pinned_raw != 0,
        created_at_ms,
    })
}

fn query_snapshots(
    conn: &Connection,
    sql: &str,
    params: impl rusqlite::Params,
) -> Result<Vec<WorkspaceSnapshot>> {
    let mut stmt = conn.prepare(sql)?;
    let mut rows = stmt.query(params)?;
    let mut snapshots = Vec::new();
    while let Some(row) = rows.next()? {
        snapshots.push(snapshot_from_row(row)?);
    }
    Ok(snapshots)
}

impl SqliteStorage {
    pub fn insert_snapshot(&self, snapshot: &WorkspaceSnapshot) -> Result<()> {
        let files_changed = usize_to_i64(snapshot.files_changed, "files_changed")?;
        let insertions = usize_to_i64(snapshot.insertions, "insertions")?;
        let deletions = usize_to_i64(snapshot.deletions, "deletions")?;

        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;

        if !thread_exists(&tx, &snapshot.thread_id)? {
            return Err(CoreError::ThreadNotFound(snapshot.thread_id.to_string()));
        }

        let persisted_node_id = match snapshot.node_id {
            Some(node_id) if node_exists(&tx, &node_id.0)? => Some(node_id.to_string()),
            Some(missing_node) => {
                tracing::debug!(
                    snapshot_id = %snapshot.id,
                    node_id = %missing_node,
                    "omitting missing node_id while persisting workspace snapshot"
                );
                None
            }
            None => None,
        };

        tx.execute(
            "INSERT INTO workspace_snapshots (
                id, thread_id, node_id, turn_id, tool_call_id, tool_name,
                trigger, label, workspace_root, worktree_path, backend,
                git_ref, commit_oid, tree_oid, base_head_oid, base_branch,
                shadow_path, files_changed, insertions, deletions, pinned,
                created_at_ms
             ) VALUES (
                ?1, ?2, ?3, ?4, ?5, ?6,
                ?7, ?8, ?9, ?10, ?11,
                ?12, ?13, ?14, ?15, ?16,
                ?17, ?18, ?19, ?20, ?21,
                ?22
             )
             ON CONFLICT(id) DO UPDATE SET
                thread_id = excluded.thread_id,
                node_id = excluded.node_id,
                turn_id = excluded.turn_id,
                tool_call_id = excluded.tool_call_id,
                tool_name = excluded.tool_name,
                trigger = excluded.trigger,
                label = excluded.label,
                workspace_root = excluded.workspace_root,
                worktree_path = excluded.worktree_path,
                backend = excluded.backend,
                git_ref = excluded.git_ref,
                commit_oid = excluded.commit_oid,
                tree_oid = excluded.tree_oid,
                base_head_oid = excluded.base_head_oid,
                base_branch = excluded.base_branch,
                shadow_path = excluded.shadow_path,
                files_changed = excluded.files_changed,
                insertions = excluded.insertions,
                deletions = excluded.deletions,
                pinned = excluded.pinned,
                created_at_ms = excluded.created_at_ms",
            params![
                snapshot.id.to_string(),
                snapshot.thread_id.to_string(),
                persisted_node_id,
                snapshot.turn_id,
                snapshot.tool_call_id,
                snapshot.tool_name,
                snapshot.trigger.as_str(),
                snapshot.label,
                snapshot.workspace_root,
                snapshot.worktree_path,
                snapshot.backend.as_str(),
                snapshot.git_ref,
                snapshot.commit_oid,
                snapshot.tree_oid,
                snapshot.base_head_oid,
                snapshot.base_branch,
                snapshot.shadow_path,
                files_changed,
                insertions,
                deletions,
                i64::from(snapshot.pinned),
                snapshot.created_at_ms,
            ],
        )?;

        tx.commit()?;
        Ok(())
    }

    pub fn get_snapshot(&self, snapshot_id: &SnapshotId) -> Result<Option<WorkspaceSnapshot>> {
        let conn = self.lock()?;
        let sql = format!("SELECT {SNAPSHOT_COLUMNS} FROM workspace_snapshots WHERE id = ?1");
        let mut stmt = conn.prepare(&sql)?;
        let mut rows = stmt.query(params![snapshot_id.to_string()])?;
        match rows.next()? {
            Some(row) => Ok(Some(snapshot_from_row(row)?)),
            None => Ok(None),
        }
    }

    pub fn list_snapshots_for_thread(
        &self,
        thread_id: &ThreadId,
    ) -> Result<Vec<WorkspaceSnapshot>> {
        let conn = self.lock()?;
        let sql = format!(
            "SELECT {SNAPSHOT_COLUMNS} FROM workspace_snapshots
             WHERE thread_id = ?1
             ORDER BY created_at_ms DESC, id DESC
             LIMIT ?2"
        );
        query_snapshots(
            &conn,
            &sql,
            params![thread_id.to_string(), MAX_LIST_SNAPSHOTS_LIMIT],
        )
    }

    pub fn list_snapshots_for_workspace(
        &self,
        workspace_root: &str,
    ) -> Result<Vec<WorkspaceSnapshot>> {
        let conn = self.lock()?;
        let sql = format!(
            "SELECT {SNAPSHOT_COLUMNS} FROM workspace_snapshots
             WHERE workspace_root = ?1
             ORDER BY created_at_ms DESC, id DESC
             LIMIT ?2"
        );
        query_snapshots(
            &conn,
            &sql,
            params![workspace_root, MAX_LIST_SNAPSHOTS_LIMIT],
        )
    }

    pub fn latest_snapshot_for_thread(
        &self,
        thread_id: &ThreadId,
    ) -> Result<Option<WorkspaceSnapshot>> {
        let conn = self.lock()?;
        let sql = format!(
            "SELECT {SNAPSHOT_COLUMNS} FROM workspace_snapshots
             WHERE thread_id = ?1
             ORDER BY created_at_ms DESC, id DESC
             LIMIT 1"
        );
        let mut stmt = conn.prepare(&sql)?;
        let mut rows = stmt.query(params![thread_id.to_string()])?;
        match rows.next()? {
            Some(row) => Ok(Some(snapshot_from_row(row)?)),
            None => Ok(None),
        }
    }

    pub fn set_snapshot_pinned(&self, snapshot_id: &SnapshotId, pinned: bool) -> Result<bool> {
        let conn = self.lock()?;
        let affected = conn.execute(
            "UPDATE workspace_snapshots SET pinned = ?1 WHERE id = ?2",
            params![i64::from(pinned), snapshot_id.to_string()],
        )?;
        Ok(affected > 0)
    }

    pub fn delete_snapshot(&self, snapshot_id: &SnapshotId) -> Result<bool> {
        let conn = self.lock()?;
        let affected = conn.execute(
            "DELETE FROM workspace_snapshots WHERE id = ?1",
            params![snapshot_id.to_string()],
        )?;
        Ok(affected > 0)
    }

    pub fn prune_snapshots_for_thread(
        &self,
        thread_id: &ThreadId,
        max_snapshots: usize,
    ) -> Result<Vec<WorkspaceSnapshot>> {
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;

        let select_sql = format!(
            "SELECT {SNAPSHOT_COLUMNS} FROM workspace_snapshots
             WHERE thread_id = ?1 AND pinned = 0
             ORDER BY created_at_ms DESC, id DESC"
        );
        let unpinned = query_snapshots(&tx, &select_sql, params![thread_id.to_string()])?;
        let pruned: Vec<WorkspaceSnapshot> = unpinned.into_iter().skip(max_snapshots).collect();

        if !pruned.is_empty() {
            let mut delete_stmt = tx.prepare("DELETE FROM workspace_snapshots WHERE id = ?1")?;
            for snapshot in &pruned {
                delete_stmt.execute(params![snapshot.id.to_string()])?;
            }
        }

        tx.commit()?;
        Ok(pruned)
    }
}
