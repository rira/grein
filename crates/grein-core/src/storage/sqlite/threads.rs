use std::borrow::Borrow;

use rusqlite::{params, Connection, TransactionBehavior};
use uuid::Uuid;

use crate::error::{CoreError, Result};
use crate::model::{
    AnchorId, ConversationNode, NodeId, Thread, ThreadId, ThreadKind, ThreadStatus,
};
use crate::remote_group::RemoteGroupTarget;

use super::nodes::insert_node_with_conn;
use super::{ensure_node_exists, parse_uuid, SqliteStorage};

fn serialize_remote_target(
    kind: ThreadKind,
    target: Option<&RemoteGroupTarget>,
) -> Result<Option<String>> {
    match target {
        Some(t) => {
            if kind != ThreadKind::Group {
                return Err(CoreError::Validation(format!(
                    "remote_target is only permitted on group threads, found {kind}"
                )));
            }
            t.validate()?;
            Ok(Some(serde_json::to_string(t)?))
        }
        None => Ok(None),
    }
}

fn deserialize_remote_target(
    kind: ThreadKind,
    raw: Option<String>,
) -> Result<Option<RemoteGroupTarget>> {
    match raw {
        Some(json) => {
            if kind != ThreadKind::Group {
                return Err(CoreError::Validation(format!(
                    "remote_target_json is only permitted on group threads, found {kind}"
                )));
            }
            Ok(Some(RemoteGroupTarget::from_persisted_json(&json)?))
        }
        None => Ok(None),
    }
}

fn thread_from_row(row: &rusqlite::Row<'_>) -> Result<Thread> {
    let id = parse_uuid(0, &row.get::<_, String>(0)?)?;
    let parent_node_id = parse_uuid(1, &row.get::<_, String>(1)?)?;
    let anchor_id = parse_uuid(2, &row.get::<_, String>(2)?)?;
    let active_leaf_id = parse_uuid(3, &row.get::<_, String>(3)?)?;
    let status: ThreadStatus = row.get::<_, String>(4)?.parse()?;
    let parent_thread_id = match row.get::<_, Option<String>>(8)? {
        Some(s) if !s.trim().is_empty() => Some(ThreadId(parse_uuid(8, s.trim())?)),
        _ => None,
    };
    let kind: ThreadKind = row.get::<_, String>(9)?.parse()?;
    let remote_target = deserialize_remote_target(kind, row.get::<_, Option<String>>(15)?)?;

    Ok(Thread {
        id: ThreadId(id),
        parent_node_id: NodeId(parent_node_id),
        head_node_id: NodeId(parent_node_id),
        anchor_id: AnchorId(anchor_id),
        active_leaf_id: NodeId(active_leaf_id),
        leaf_node_id: NodeId(active_leaf_id),
        status,
        state: status,
        title: row.get(5)?,
        acp_session_id: row.get(6)?,
        merged: row.get::<_, i64>(7)? != 0,
        parent_thread_id,
        kind,
        cwd: row.get(10)?,
        custom_name: row.get(11)?,
        agent_provider: row.get(12)?,
        workspace_root: row.get(13)?,
        profile_id: row.get(14)?,
        remote_target,
    })
}

pub(super) fn insert_thread_with_conn(conn: &Connection, thread: &Thread) -> Result<()> {
    if thread.parent_thread_id == Some(thread.id) {
        return Err(CoreError::CycleDetected(format!(
            "thread {} cannot be its own parent",
            thread.id
        )));
    }
    ensure_node_exists(conn, &thread.parent_node_id.0)?;
    if thread.active_leaf_id != thread.parent_node_id {
        ensure_node_exists(conn, &thread.active_leaf_id.0)?;
    }

    let now = chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0);
    let parent_thread_str = thread.parent_thread_id.map(|id| id.0.to_string());
    let remote_target_json = serialize_remote_target(thread.kind, thread.remote_target.as_ref())?;

    conn.execute(
        "INSERT INTO threads (id, parent_node_id, anchor_id, active_leaf_id, status, created_at, title, acp_session_id, merged, parent_thread_id, kind, cwd, custom_name, agent_provider, workspace_root, profile_id, remote_target_json)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
        params![
            thread.id.to_string(),
            thread.parent_node_id.to_string(),
            thread.anchor_id.to_string(),
            thread.active_leaf_id.to_string(),
            thread.status.as_str(),
            now,
            thread.title,
            thread.acp_session_id,
            i64::from(thread.merged),
            parent_thread_str,
            thread.kind.as_str(),
            thread.cwd,
            thread.custom_name,
            thread.agent_provider,
            thread.workspace_root,
            thread.profile_id,
            remote_target_json,
        ],
    )?;
    Ok(())
}

impl SqliteStorage {
    pub fn insert_thread(&self, thread: &Thread) -> Result<()> {
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        insert_thread_with_conn(&tx, thread)?;
        tx.commit()?;
        Ok(())
    }

    pub fn replace_thread_root(
        &self,
        old_thread_id: &ThreadId,
        new_root: &ConversationNode,
        replacement_thread: &Thread,
    ) -> Result<()> {
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let old_id_str = old_thread_id.0.to_string();
        let exists: i64 = tx.query_row(
            "SELECT count(*) FROM threads WHERE id = ?1",
            params![old_id_str],
            |row| row.get(0),
        )?;
        if exists == 0 {
            return Err(CoreError::ThreadNotFound(old_thread_id.to_string()));
        }
        if replacement_thread.parent_thread_id == Some(replacement_thread.id) {
            return Err(CoreError::CycleDetected(format!(
                "thread {} cannot be its own parent",
                replacement_thread.id
            )));
        }
        if replacement_thread.id != *old_thread_id
            && replacement_thread.parent_thread_id == Some(*old_thread_id)
        {
            return Err(CoreError::CycleDetected(format!(
                "replacement thread {} cannot have replaced thread {} as parent",
                replacement_thread.id, old_thread_id
            )));
        }
        insert_node_with_conn(&tx, new_root)?;
        if replacement_thread.id == *old_thread_id {
            ensure_node_exists(&tx, &replacement_thread.parent_node_id.0)?;
            if replacement_thread.active_leaf_id != replacement_thread.parent_node_id {
                ensure_node_exists(&tx, &replacement_thread.active_leaf_id.0)?;
            }
            let parent_thread_str = replacement_thread
                .parent_thread_id
                .map(|id| id.0.to_string());
            let remote_target_json = serialize_remote_target(
                replacement_thread.kind,
                replacement_thread.remote_target.as_ref(),
            )?;
            let updated = tx.execute(
                "UPDATE threads
                 SET parent_node_id = ?1,
                     anchor_id = ?2,
                     active_leaf_id = ?3,
                     status = ?4,
                     title = ?5,
                     acp_session_id = ?6,
                     merged = ?7,
                     parent_thread_id = ?8,
                     kind = ?9,
                     cwd = ?10,
                     custom_name = ?11,
                     agent_provider = ?12,
                     workspace_root = ?13,
                     profile_id = ?14,
                     remote_target_json = ?15
                 WHERE id = ?16",
                params![
                    replacement_thread.parent_node_id.to_string(),
                    replacement_thread.anchor_id.to_string(),
                    replacement_thread.active_leaf_id.to_string(),
                    replacement_thread.status.as_str(),
                    replacement_thread.title,
                    replacement_thread.acp_session_id,
                    i64::from(replacement_thread.merged),
                    parent_thread_str,
                    replacement_thread.kind.as_str(),
                    replacement_thread.cwd,
                    replacement_thread.custom_name,
                    replacement_thread.agent_provider,
                    replacement_thread.workspace_root,
                    replacement_thread.profile_id,
                    remote_target_json,
                    old_id_str,
                ],
            )?;
            if updated == 0 {
                return Err(CoreError::ThreadNotFound(old_thread_id.to_string()));
            }
        } else {
            insert_thread_with_conn(&tx, replacement_thread)?;
            let new_id_str = replacement_thread.id.0.to_string();
            for sql in [
                "UPDATE threads SET parent_thread_id = ?2 WHERE parent_thread_id = ?1",
                "UPDATE execution_spans SET thread_id = ?2 WHERE thread_id = ?1",
                "UPDATE workspace_snapshots SET thread_id = ?2 WHERE thread_id = ?1",
                "UPDATE race_sessions SET parent_thread_id = ?2 WHERE parent_thread_id = ?1",
                "UPDATE race_sessions SET winner_thread_id = ?2 WHERE winner_thread_id = ?1",
                "UPDATE race_racers SET thread_id = ?2 WHERE thread_id = ?1",
            ] {
                tx.execute(sql, params![old_id_str, new_id_str])?;
            }
            let deleted = tx.execute("DELETE FROM threads WHERE id = ?1", params![old_id_str])?;
            if deleted == 0 {
                return Err(CoreError::ThreadNotFound(old_thread_id.to_string()));
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn create_thread_with_kind(
        &self,
        parent_node_id: NodeId,
        anchor_id: AnchorId,
        title: Option<&str>,
        parent_thread_id: Option<ThreadId>,
        kind: ThreadKind,
        cwd: Option<&str>,
    ) -> Result<ThreadId> {
        let mut thread = Thread::new(
            ThreadId::new_v7(),
            parent_node_id,
            anchor_id,
            parent_node_id,
            ThreadStatus::Idle,
        )
        .with_kind(kind);
        if let Some(t) = title {
            thread.title = t.to_string();
        }
        thread.parent_thread_id = parent_thread_id;
        thread.cwd = cwd.map(ToOwned::to_owned);
        self.insert_thread(&thread)?;
        Ok(thread.id)
    }

    pub fn create_thread_with_parent(
        &self,
        parent_node_id: NodeId,
        anchor_id: AnchorId,
        title: Option<&str>,
        parent_thread_id: Option<ThreadId>,
    ) -> Result<ThreadId> {
        self.create_thread_with_kind(
            parent_node_id,
            anchor_id,
            title,
            parent_thread_id,
            ThreadKind::Agent,
            None,
        )
    }

    pub fn create_thread<B1: Borrow<Uuid>, B2: Borrow<Uuid>>(
        &self,
        parent_node_id: B1,
        anchor_id: B2,
    ) -> Result<ThreadId> {
        self.create_thread_with_parent(
            NodeId(*parent_node_id.borrow()),
            AnchorId(*anchor_id.borrow()),
            None,
            None,
        )
    }

    pub fn create_thread_with_title(
        &self,
        parent_node_id: NodeId,
        anchor_id: AnchorId,
        title: &str,
    ) -> Result<ThreadId> {
        self.create_thread_with_parent(parent_node_id, anchor_id, Some(title), None)
    }

    pub fn reparent_child_threads(
        &self,
        old_parent_id: &ThreadId,
        new_parent_id: Option<&ThreadId>,
    ) -> Result<usize> {
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let old_parent_str = old_parent_id.0.to_string();
        let affected = if let Some(new_parent) = new_parent_id {
            if new_parent == old_parent_id {
                return Err(CoreError::CycleDetected(format!(
                    "cannot reparent children of thread {old_parent_id} onto itself"
                )));
            }
            let new_parent_str = new_parent.0.to_string();
            let creates_cycle: bool = tx.query_row(
                "WITH RECURSIVE descendants(id) AS (
                     SELECT id FROM threads WHERE parent_thread_id = ?1
                     UNION
                     SELECT t.id FROM threads t
                     INNER JOIN descendants d ON t.parent_thread_id = d.id
                 )
                 SELECT EXISTS(SELECT 1 FROM descendants WHERE id = ?2)",
                params![old_parent_str, new_parent_str],
                |row| row.get(0),
            )?;
            if creates_cycle {
                return Err(CoreError::CycleDetected(format!(
                    "cannot reparent children of thread {old_parent_id} onto descendant thread {new_parent}"
                )));
            }
            tx.execute(
                "UPDATE threads SET parent_thread_id = ?1 WHERE parent_thread_id = ?2 AND id != ?1",
                params![new_parent_str, old_parent_str],
            )?
        } else {
            tx.execute(
                "UPDATE threads SET parent_thread_id = NULL WHERE parent_thread_id = ?1",
                params![old_parent_str],
            )?
        };
        tx.commit()?;
        Ok(affected)
    }

    fn update_thread_field<P: rusqlite::ToSql>(
        &self,
        thread_id: &Uuid,
        sql: &str,
        value: P,
    ) -> Result<()> {
        let conn = self.lock()?;
        let rows = conn.execute(sql, params![value, thread_id.to_string()])?;
        if rows == 0 {
            return Err(CoreError::ThreadNotFound(thread_id.to_string()));
        }
        Ok(())
    }

    pub fn update_thread_title(&self, thread_id: &ThreadId, title: &str) -> Result<()> {
        self.update_thread_field(
            &thread_id.0,
            "UPDATE threads SET title = ?1 WHERE id = ?2",
            title,
        )
    }

    pub fn update_thread_acp_session_id(
        &self,
        thread_id: &ThreadId,
        session_id: Option<&str>,
    ) -> Result<()> {
        self.update_thread_field(
            &thread_id.0,
            "UPDATE threads SET acp_session_id = ?1 WHERE id = ?2",
            session_id,
        )
    }

    pub fn mark_thread_merged(&self, thread_id: &ThreadId, merged: bool) -> Result<()> {
        let merged_flag = i64::from(merged);
        self.update_thread_field(
            &thread_id.0,
            "UPDATE threads SET merged = ?1 WHERE id = ?2",
            merged_flag,
        )
    }

    pub fn update_thread_cwd(&self, thread_id: &ThreadId, cwd: Option<&str>) -> Result<()> {
        self.update_thread_field(
            &thread_id.0,
            "UPDATE threads SET cwd = ?1 WHERE id = ?2",
            cwd,
        )
    }

    pub fn update_thread_custom_name(
        &self,
        thread_id: &ThreadId,
        custom_name: Option<&str>,
    ) -> Result<()> {
        self.update_thread_field(
            &thread_id.0,
            "UPDATE threads SET custom_name = ?1 WHERE id = ?2",
            custom_name,
        )
    }

    pub fn update_thread_agent_provider(
        &self,
        thread_id: &ThreadId,
        provider: Option<&str>,
    ) -> Result<()> {
        self.update_thread_field(
            &thread_id.0,
            "UPDATE threads SET agent_provider = ?1 WHERE id = ?2",
            provider,
        )
    }

    pub fn set_thread_workspace_root(
        &self,
        thread_id: ThreadId,
        workspace_root: Option<&str>,
    ) -> Result<()> {
        self.update_thread_field(
            &thread_id.0,
            "UPDATE threads SET workspace_root = ?1 WHERE id = ?2",
            workspace_root,
        )
    }

    pub fn update_thread_profile_id(
        &self,
        thread_id: &ThreadId,
        profile_id: Option<&str>,
    ) -> Result<()> {
        self.update_thread_field(
            &thread_id.0,
            "UPDATE threads SET profile_id = ?1 WHERE id = ?2",
            profile_id,
        )
    }

    pub fn get_thread<B: Borrow<Uuid>>(&self, thread_id: B) -> Result<Option<Thread>> {
        let t_ref = thread_id.borrow();
        let conn = self.lock()?;
        let mut stmt = conn.prepare_cached(
            "SELECT id, parent_node_id, anchor_id, active_leaf_id, status, title, acp_session_id, merged, parent_thread_id, kind, cwd, custom_name, agent_provider, workspace_root, profile_id, remote_target_json
             FROM threads WHERE id = ?1",
        )?;
        let mut rows = stmt.query(params![t_ref.to_string()])?;

        match rows.next()? {
            Some(row) => Ok(Some(thread_from_row(row)?)),
            None => Ok(None),
        }
    }

    pub fn list_threads(&self) -> Result<Vec<Thread>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare_cached(
            "SELECT id, parent_node_id, anchor_id, active_leaf_id, status, title, acp_session_id, merged, parent_thread_id, kind, cwd, custom_name, agent_provider, workspace_root, profile_id, remote_target_json
             FROM threads ORDER BY created_at ASC, rowid ASC",
        )?;
        let mut rows = stmt.query([])?;
        let mut threads = Vec::new();
        while let Some(row) = rows.next()? {
            threads.push(thread_from_row(row)?);
        }
        Ok(threads)
    }

    pub fn delete_thread<B: Borrow<Uuid>>(&self, thread_id: B) -> Result<bool> {
        let conn = self.lock()?;
        let affected = conn.execute(
            "DELETE FROM threads WHERE id = ?1",
            params![thread_id.borrow().to_string()],
        )?;
        Ok(affected > 0)
    }

    pub fn get_thread_leaf<B: Borrow<Uuid>>(&self, thread_id: B) -> Result<NodeId> {
        let t_ref = thread_id.borrow();
        let t = self
            .get_thread(t_ref)?
            .ok_or_else(|| CoreError::ThreadNotFound(t_ref.to_string()))?;
        Ok(t.active_leaf_id)
    }

    pub fn get_active_leaf<B: Borrow<Uuid>>(&self, thread_id: B) -> Result<NodeId> {
        self.get_thread_leaf(thread_id)
    }

    pub fn update_thread_leaf<B1: Borrow<Uuid>, B2: Borrow<Uuid>>(
        &self,
        thread_id: B1,
        leaf_id: B2,
    ) -> Result<()> {
        let t_ref = thread_id.borrow();
        let l_ref = leaf_id.borrow();
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure_node_exists(&tx, l_ref)?;

        let rows = tx.execute(
            "UPDATE threads SET active_leaf_id = ?1 WHERE id = ?2",
            params![l_ref.to_string(), t_ref.to_string()],
        )?;
        if rows == 0 {
            return Err(CoreError::ThreadNotFound(t_ref.to_string()));
        }
        tx.commit()?;
        Ok(())
    }

    pub fn update_active_leaf<B1: Borrow<Uuid>, B2: Borrow<Uuid>>(
        &self,
        thread_id: B1,
        leaf_id: B2,
    ) -> Result<()> {
        self.update_thread_leaf(thread_id, leaf_id)
    }

    pub fn update_thread_status<B: Borrow<Uuid>>(
        &self,
        thread_id: B,
        status: ThreadStatus,
    ) -> Result<()> {
        self.update_thread_field(
            thread_id.borrow(),
            "UPDATE threads SET status = ?1 WHERE id = ?2",
            status.as_str(),
        )
    }

    pub fn update_thread_state<B: Borrow<Uuid>>(
        &self,
        thread_id: B,
        state: ThreadStatus,
    ) -> Result<()> {
        self.update_thread_status(thread_id, state)
    }

    pub fn get_thread_state<B: Borrow<Uuid>>(&self, thread_id: B) -> Result<ThreadStatus> {
        let t_ref = thread_id.borrow();
        self.get_thread(t_ref)?
            .map(|t| t.status)
            .ok_or_else(|| CoreError::ThreadNotFound(t_ref.to_string()))
    }

    pub fn reset_inflight_thread_statuses(&self) -> Result<usize> {
        let conn = self.lock()?;
        let affected = conn.execute(
            "UPDATE threads SET status = 'idle' WHERE status NOT IN ('idle', 'error')",
            [],
        )?;
        Ok(affected)
    }
}
