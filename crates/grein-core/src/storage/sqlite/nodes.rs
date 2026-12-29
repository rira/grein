use std::borrow::Borrow;
use std::collections::HashSet;

use rusqlite::{params, Connection, TransactionBehavior};
use uuid::Uuid;

use crate::blackboard::{BlackboardEntry, BlackboardEntryKind};
use crate::error::{CoreError, Result};
use crate::model::{
    Anchor, AnchorId, AuthorRole, BlackboardEntryId, ConversationNode, NodeHeader, NodeId,
};

use super::{ensure_node_exists, parse_uuid, SqliteStorage};

const MAX_LIST_NODES_LIMIT: i64 = 100_000;
const MAX_LIST_CHILDREN_LIMIT: i64 = 10_000;
const MAX_LIST_ROOT_NODES_LIMIT: i64 = 10_000;
const MAX_LIST_ANCHORS_LIMIT: i64 = 50_000;
const MAX_LIST_BLACKBOARD_LIMIT: i64 = 10_000;

fn ensure_under_cap(current_len: usize, limit: i64, query_name: &str) -> Result<()> {
    let max_rows = usize::try_from(limit).unwrap_or(usize::MAX);
    if current_len >= max_rows {
        return Err(CoreError::Storage(format!(
            "{query_name} query exceeded cap of {limit} rows"
        )));
    }
    Ok(())
}

fn node_from_row(row: &rusqlite::Row<'_>) -> Result<ConversationNode> {
    let id_str: String = row.get(0)?;
    let parent_id_str: Option<String> = row.get(1)?;
    let role_str: String = row.get(2)?;
    let content: String = row.get(3)?;

    let node_id = parse_uuid(0, &id_str)?;
    let parent_id = match parent_id_str {
        Some(s) => Some(NodeId(parse_uuid(1, &s)?)),
        None => None,
    };
    let role: AuthorRole = role_str.parse()?;

    Ok(ConversationNode {
        id: NodeId(node_id),
        parent_id,
        role,
        content,
    })
}

fn node_header_from_row(row: &rusqlite::Row<'_>) -> Result<NodeHeader> {
    let id_str: String = row.get(0)?;
    let parent_id_str: Option<String> = row.get(1)?;
    let role_str: String = row.get(2)?;
    let created_at: i64 = row.get(3)?;
    let is_internal_root_int: i64 = row.get(4)?;

    let node_id = parse_uuid(0, &id_str)?;
    let parent_id = match parent_id_str {
        Some(s) => Some(NodeId(parse_uuid(1, &s)?)),
        None => None,
    };
    let role: AuthorRole = role_str.parse()?;

    Ok(NodeHeader {
        id: NodeId(node_id),
        parent_id,
        role,
        created_at,
        is_internal_root: is_internal_root_int != 0,
    })
}

fn anchor_from_row_at(
    row: &rusqlite::Row<'_>,
    offset: usize,
) -> std::result::Result<Anchor, rusqlite::Error> {
    let level: u8 = row.get(offset)?;
    let title: String = row.get(offset + 1)?;
    let slug: String = row.get(offset + 2)?;
    let line_number: i64 = row.get(offset + 3)?;
    Ok(Anchor {
        level,
        title,
        slug,
        line_number: usize::try_from(line_number).unwrap_or(0),
    })
}

fn anchor_from_row(row: &rusqlite::Row<'_>) -> std::result::Result<Anchor, rusqlite::Error> {
    anchor_from_row_at(row, 0)
}

fn query_node_with_stmt(
    stmt: &mut rusqlite::Statement<'_>,
    id: &Uuid,
) -> Result<Option<ConversationNode>> {
    let mut rows = stmt.query(params![id.to_string()])?;
    match rows.next()? {
        Some(row) => Ok(Some(node_from_row(row)?)),
        None => Ok(None),
    }
}

pub(super) fn insert_node_with_conn(conn: &Connection, node: &ConversationNode) -> Result<()> {
    if let Some(parent_id) = node.parent_id {
        if *parent_id == *node.id {
            return Err(CoreError::CycleDetected(format!(
                "node {} cannot be its own parent",
                node.id
            )));
        }
        ensure_node_exists(conn, &parent_id.0)?;
    }

    let parent_str = node.parent_id.map(|p| p.to_string());
    let now = chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0);

    conn.execute(
        "INSERT INTO nodes (id, parent_id, role, content, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            node.id.to_string(),
            parent_str,
            node.role.as_str(),
            node.content,
            now,
        ],
    )?;
    Ok(())
}

impl SqliteStorage {
    pub fn insert_anchor(&self, anchor_id: &Uuid, anchor: &Anchor) -> Result<()> {
        let line_number = i64::try_from(anchor.line_number).map_err(|_| {
            CoreError::Validation(format!(
                "anchor line_number exceeds i64::MAX: {}",
                anchor.line_number
            ))
        })?;
        let conn = self.lock()?;
        let now = chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0);
        conn.execute(
            "INSERT INTO anchors (id, level, title, slug, line_number, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                anchor_id.to_string(),
                anchor.level,
                anchor.title,
                anchor.slug,
                line_number,
                now,
            ],
        )?;
        Ok(())
    }

    pub fn get_anchor<B: Borrow<Uuid>>(&self, anchor_id: B) -> Result<Option<Anchor>> {
        let conn = self.lock()?;
        let mut stmt =
            conn.prepare("SELECT level, title, slug, line_number FROM anchors WHERE id = ?1")?;
        let mut rows = stmt.query(params![anchor_id.borrow().to_string()])?;
        match rows.next()? {
            Some(row) => Ok(Some(anchor_from_row(row)?)),
            None => Ok(None),
        }
    }

    pub fn list_anchors(&self) -> Result<Vec<(AnchorId, Anchor)>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT id, level, title, slug, line_number
             FROM anchors
             ORDER BY created_at ASC, rowid ASC
             LIMIT ?1",
        )?;
        let fetch_limit = MAX_LIST_ANCHORS_LIMIT.saturating_add(1);
        let mut rows = stmt.query(params![fetch_limit])?;
        let mut anchors = Vec::new();
        while let Some(row) = rows.next()? {
            ensure_under_cap(anchors.len(), MAX_LIST_ANCHORS_LIMIT, "list_anchors")?;
            let id_str: String = row.get(0)?;
            let anchor_id = AnchorId(parse_uuid(0, &id_str)?);
            anchors.push((anchor_id, anchor_from_row_at(row, 1)?));
        }
        Ok(anchors)
    }

    pub fn link_node_anchor<B1: Borrow<Uuid>, B2: Borrow<Uuid>>(
        &self,
        node_id: B1,
        anchor_id: B2,
    ) -> Result<()> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO node_anchors (node_id, anchor_id) VALUES (?1, ?2) ON CONFLICT(node_id, anchor_id) DO NOTHING",
            params![node_id.borrow().to_string(), anchor_id.borrow().to_string()],
        )?;
        Ok(())
    }

    pub fn list_anchors_for_node<B: Borrow<Uuid>>(&self, node_id: B) -> Result<Vec<Anchor>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT a.level, a.title, a.slug, a.line_number
             FROM anchors a
             JOIN node_anchors na ON na.anchor_id = a.id
             WHERE na.node_id = ?1
             ORDER BY a.line_number ASC, a.rowid ASC
             LIMIT ?2",
        )?;
        let fetch_limit = MAX_LIST_ANCHORS_LIMIT.saturating_add(1);
        let rows = stmt.query_map(
            params![node_id.borrow().to_string(), fetch_limit],
            anchor_from_row,
        )?;
        let mut anchors = Vec::new();
        for r in rows {
            ensure_under_cap(
                anchors.len(),
                MAX_LIST_ANCHORS_LIMIT,
                "list_anchors_for_node",
            )?;
            anchors.push(r?);
        }
        Ok(anchors)
    }

    pub fn insert_node(&self, node: &ConversationNode) -> Result<()> {
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        insert_node_with_conn(&tx, node)?;
        tx.commit()?;
        Ok(())
    }

    pub fn get_node<B: Borrow<Uuid>>(&self, id: B) -> Result<Option<ConversationNode>> {
        let conn = self.lock()?;
        let mut stmt =
            conn.prepare("SELECT id, parent_id, role, content FROM nodes WHERE id = ?1")?;
        query_node_with_stmt(&mut stmt, id.borrow())
    }

    pub fn get_children<B: Borrow<Uuid>>(&self, parent_id: B) -> Result<Vec<ConversationNode>> {
        let pid_ref = parent_id.borrow();
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT id, parent_id, role, content FROM nodes WHERE parent_id = ?1 ORDER BY created_at ASC, rowid ASC LIMIT ?2",
        )?;
        let fetch_limit = MAX_LIST_CHILDREN_LIMIT.saturating_add(1);
        let mut rows = stmt.query(params![pid_ref.to_string(), fetch_limit])?;

        let mut children = Vec::new();
        while let Some(row) = rows.next()? {
            ensure_under_cap(children.len(), MAX_LIST_CHILDREN_LIMIT, "get_children")?;
            children.push(node_from_row(row)?);
        }
        Ok(children)
    }

    pub fn list_nodes(&self) -> Result<Vec<ConversationNode>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT id, parent_id, role, content FROM nodes ORDER BY created_at ASC, rowid ASC LIMIT ?1",
        )?;
        let fetch_limit = MAX_LIST_NODES_LIMIT.saturating_add(1);
        let mut rows = stmt.query(params![fetch_limit])?;
        let mut nodes = Vec::new();
        while let Some(row) = rows.next()? {
            ensure_under_cap(nodes.len(), MAX_LIST_NODES_LIMIT, "list_nodes")?;
            nodes.push(node_from_row(row)?);
        }
        Ok(nodes)
    }

    pub fn list_node_headers(&self) -> Result<Vec<NodeHeader>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare_cached(
            "SELECT id, parent_id, role, created_at,
                    CASE WHEN parent_id IS NULL AND role = 'system' AND (content = '' OR content = 'Session initialized') THEN 1 ELSE 0 END
             FROM nodes
             ORDER BY created_at ASC, rowid ASC
             LIMIT ?1",
        )?;
        let fetch_limit = MAX_LIST_NODES_LIMIT.saturating_add(1);
        let mut rows = stmt.query(params![fetch_limit])?;
        let mut headers = Vec::new();
        while let Some(row) = rows.next()? {
            ensure_under_cap(headers.len(), MAX_LIST_NODES_LIMIT, "list_node_headers")?;
            headers.push(node_header_from_row(row)?);
        }
        Ok(headers)
    }

    pub fn list_root_nodes(&self) -> Result<Vec<ConversationNode>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT id, parent_id, role, content FROM nodes WHERE parent_id IS NULL ORDER BY created_at ASC, rowid ASC LIMIT ?1",
        )?;
        let fetch_limit = MAX_LIST_ROOT_NODES_LIMIT.saturating_add(1);
        let mut rows = stmt.query(params![fetch_limit])?;
        let mut nodes = Vec::new();
        while let Some(row) = rows.next()? {
            ensure_under_cap(nodes.len(), MAX_LIST_ROOT_NODES_LIMIT, "list_root_nodes")?;
            nodes.push(node_from_row(row)?);
        }
        Ok(nodes)
    }

    pub fn list_recent_user_prompts(&self, limit: usize) -> Result<Vec<String>> {
        if limit == 0 {
            return Ok(Vec::new());
        }

        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT content FROM nodes WHERE role = ?1 ORDER BY created_at DESC, rowid DESC",
        )?;
        let mut rows = stmt.query(params![AuthorRole::User.as_str()])?;

        let initial_cap = limit.min(256);
        let mut prompts = Vec::with_capacity(initial_cap);
        let mut seen = HashSet::with_capacity(initial_cap);
        while let Some(row) = rows.next()? {
            let content: String = row.get(0)?;
            let trimmed = content.trim();
            if trimmed.is_empty() || seen.contains(trimmed) {
                continue;
            }
            let prompt = trimmed.to_string();
            seen.insert(prompt.clone());
            prompts.push(prompt);
            if prompts.len() >= limit {
                break;
            }
        }
        Ok(prompts)
    }

    pub fn get_trunk_path<B: Borrow<Uuid>>(&self, leaf_id: B) -> Result<Vec<ConversationNode>> {
        let conn = self.lock()?;
        let mut stmt =
            conn.prepare_cached("SELECT id, parent_id, role, content FROM nodes WHERE id = ?1")?;
        let mut path = Vec::new();
        let mut current_id = *leaf_id.borrow();
        let mut visited = HashSet::new();
        let mut expected_parent: Option<Uuid> = None;

        loop {
            let Some(node) = query_node_with_stmt(&mut stmt, &current_id)? else {
                if path.is_empty() {
                    return Err(CoreError::NodeNotFound(leaf_id.borrow().to_string()));
                }
                if let Some(missing_parent) = expected_parent {
                    return Err(CoreError::DanglingParent(missing_parent.to_string()));
                }
                break;
            };
            if !visited.insert(node.id.0) {
                return Err(CoreError::CycleDetected(format!(
                    "cycle detected at node {}",
                    node.id
                )));
            }
            let parent = node.parent_id.map(|p| p.0);
            path.push(node);
            match parent {
                Some(p_id) => {
                    expected_parent = Some(p_id);
                    current_id = p_id;
                }
                None => break,
            }
        }

        path.reverse();
        Ok(path)
    }

    pub fn insert_blackboard_entry(&self, entry: &BlackboardEntry) -> Result<()> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO blackboard_entries (id, key, value, kind, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(key) DO UPDATE SET
                id = excluded.id,
                value = excluded.value,
                kind = excluded.kind,
                created_at = excluded.created_at",
            params![
                entry.id.to_string(),
                entry.key,
                entry.value,
                entry.kind.as_str(),
                entry.created_at,
            ],
        )?;
        Ok(())
    }

    pub fn get_blackboard_entry(&self, key: &str) -> Result<Option<BlackboardEntry>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT id, key, value, kind, created_at FROM blackboard_entries WHERE key = ?1",
        )?;
        let mut rows = stmt.query(params![key])?;

        if let Some(row) = rows.next()? {
            let id_str: String = row.get(0)?;
            let key_str: String = row.get(1)?;
            let value_str: String = row.get(2)?;
            let kind_str: String = row.get(3)?;
            let created_at: i64 = row.get(4)?;

            let id = BlackboardEntryId(parse_uuid(0, &id_str)?);
            let kind = kind_str.parse::<BlackboardEntryKind>()?;

            Ok(Some(BlackboardEntry {
                id,
                key: key_str,
                value: value_str,
                kind,
                created_at,
            }))
        } else {
            Ok(None)
        }
    }

    pub fn list_blackboard_entries(&self) -> Result<Vec<BlackboardEntry>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT id, key, value, kind, created_at FROM blackboard_entries ORDER BY created_at ASC LIMIT ?1",
        )?;
        let fetch_limit = MAX_LIST_BLACKBOARD_LIMIT.saturating_add(1);
        let rows = stmt.query_map(params![fetch_limit], |row| {
            let id_str: String = row.get(0)?;
            let key_str: String = row.get(1)?;
            let value_str: String = row.get(2)?;
            let kind_str: String = row.get(3)?;
            let created_at: i64 = row.get(4)?;
            Ok((id_str, key_str, value_str, kind_str, created_at))
        })?;

        let mut entries = Vec::new();
        for r in rows {
            ensure_under_cap(
                entries.len(),
                MAX_LIST_BLACKBOARD_LIMIT,
                "list_blackboard_entries",
            )?;
            let (id_str, key_str, value_str, kind_str, created_at) = r?;
            let id = BlackboardEntryId(parse_uuid(0, &id_str)?);
            let kind = kind_str.parse::<BlackboardEntryKind>()?;
            entries.push(BlackboardEntry {
                id,
                key: key_str,
                value: value_str,
                kind,
                created_at,
            });
        }
        Ok(entries)
    }

    pub fn delete_blackboard_entry(&self, key: &str) -> Result<bool> {
        let conn = self.lock()?;
        let affected = conn.execute(
            "DELETE FROM blackboard_entries WHERE key = ?1",
            params![key],
        )?;
        Ok(affected > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ensure_under_cap_enforces_pre_push_row_limit() {
        let limit: i64 = 3;
        assert!(ensure_under_cap(2, limit, "test_query").is_ok());
        let at_limit = ensure_under_cap(3, limit, "test_query")
            .expect_err("current_len == limit must reject the next row");
        assert!(matches!(at_limit, CoreError::Storage(_)));
        let over_limit = ensure_under_cap(4, limit, "test_query")
            .expect_err("current_len > limit must reject the next row");
        assert!(matches!(over_limit, CoreError::Storage(_)));
    }

    #[test]
    fn link_node_anchor_errors_on_missing_fk_and_ignores_duplicates() {
        let storage = SqliteStorage::in_memory().expect("in-memory sqlite");
        let node = ConversationNode::new_root(AuthorRole::User, "hello");
        storage.insert_node(&node).expect("insert node");
        let anchor_id = Uuid::now_v7();
        let anchor = Anchor {
            level: 1,
            title: "Title".to_string(),
            slug: "title".to_string(),
            line_number: 1,
        };
        storage
            .insert_anchor(&anchor_id, &anchor)
            .expect("insert anchor");

        storage
            .link_node_anchor(node.id.0, anchor_id)
            .expect("initial link");
        storage
            .link_node_anchor(node.id.0, anchor_id)
            .expect("duplicate link is ignored");

        assert!(storage.link_node_anchor(Uuid::now_v7(), anchor_id).is_err());
        assert!(storage.link_node_anchor(node.id.0, Uuid::now_v7()).is_err());
    }

    #[test]
    fn list_recent_user_prompts_orders_by_created_at_desc_then_rowid_desc() {
        let storage = SqliteStorage::in_memory().expect("in-memory sqlite");
        {
            let conn = storage.lock().expect("lock sqlite");
            for (prompt, created_at) in [
                ("newer-ts-lower-rowid", 300_i64),
                ("tie-first-inserted", 200_i64),
                ("tie-second-inserted", 200_i64),
                ("older-ts-higher-rowid", 100_i64),
            ] {
                conn.execute(
                    "INSERT INTO nodes (id, parent_id, role, content, created_at)
                     VALUES (?1, NULL, 'user', ?2, ?3)",
                    params![Uuid::now_v7().to_string(), prompt, created_at],
                )
                .expect("insert prompt node");
            }
        }

        let prompts = storage
            .list_recent_user_prompts(10)
            .expect("list recent prompts");
        assert_eq!(
            prompts,
            vec![
                "newer-ts-lower-rowid",
                "tie-second-inserted",
                "tie-first-inserted",
                "older-ts-higher-rowid",
            ]
        );
    }
}
