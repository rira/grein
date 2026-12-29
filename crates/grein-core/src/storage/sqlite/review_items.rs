use rusqlite::{
    params, params_from_iter, types::Value as SqlValue, Connection, TransactionBehavior,
};

use crate::error::{CoreError, Result};
use crate::model::{ReviewItemId, ThreadId};
use crate::review_inbox::{
    ResolveReviewItemInput, ReviewInboxFilter, ReviewItem, ReviewItemKind, ReviewItemPriority,
    ReviewItemStatus, UpdateReviewItemInput, UpsertReviewItemInput,
};

use super::{parse_uuid, SqliteStorage};

const REVIEW_ITEM_COLUMNS: &str = "id, kind, status, priority, title, summary, target, \
    dedupe_key, workspace_root, thread_id, source_agent, resolution_note, \
    created_at_ms, updated_at_ms, resolved_at_ms";

fn thread_exists(conn: &Connection, thread_id: &ThreadId) -> Result<bool> {
    let count: i64 = conn.query_row(
        "SELECT count(*) FROM threads WHERE id = ?1",
        params![thread_id.to_string()],
        |row| row.get(0),
    )?;
    Ok(count > 0)
}

fn review_item_from_row(row: &rusqlite::Row<'_>) -> Result<ReviewItem> {
    let id_str: String = row.get(0)?;
    let kind_str: String = row.get(1)?;
    let status_str: String = row.get(2)?;
    let priority_str: String = row.get(3)?;
    let title: String = row.get(4)?;
    let summary: String = row.get(5)?;
    let target: Option<String> = row.get(6)?;
    let dedupe_key: Option<String> = row.get(7)?;
    let workspace_root: Option<String> = row.get(8)?;
    let thread_id_str: Option<String> = row.get(9)?;
    let source_agent: Option<String> = row.get(10)?;
    let resolution_note: Option<String> = row.get(11)?;
    let created_at_ms: i64 = row.get(12)?;
    let updated_at_ms: i64 = row.get(13)?;
    let resolved_at_ms: Option<i64> = row.get(14)?;

    let id = ReviewItemId(parse_uuid(0, &id_str)?);
    let kind: ReviewItemKind = kind_str.parse()?;
    let status: ReviewItemStatus = status_str.parse()?;
    let priority: ReviewItemPriority = priority_str.parse()?;
    let thread_id = match thread_id_str {
        Some(s) if !s.trim().is_empty() => Some(ThreadId(parse_uuid(9, s.trim())?)),
        _ => None,
    };

    Ok(ReviewItem {
        id,
        kind,
        status,
        priority,
        title,
        summary,
        target,
        dedupe_key,
        workspace_root,
        thread_id,
        source_agent,
        resolution_note,
        created_at_ms,
        updated_at_ms,
        resolved_at_ms,
    })
}

fn fetch_review_item_by_id(conn: &Connection, id: &ReviewItemId) -> Result<Option<ReviewItem>> {
    let sql = format!("SELECT {REVIEW_ITEM_COLUMNS} FROM review_items WHERE id = ?1");
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query(params![id.to_string()])?;
    match rows.next()? {
        Some(row) => Ok(Some(review_item_from_row(row)?)),
        None => Ok(None),
    }
}

fn fetch_review_item_by_dedupe(
    conn: &Connection,
    workspace_root: Option<&str>,
    dedupe_key: &str,
) -> Result<Option<ReviewItem>> {
    let sql = format!(
        "SELECT {REVIEW_ITEM_COLUMNS} FROM review_items
         WHERE COALESCE(workspace_root, '') = COALESCE(?1, '') AND dedupe_key = ?2
         LIMIT 1"
    );
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query(params![workspace_root, dedupe_key])?;
    match rows.next()? {
        Some(row) => Ok(Some(review_item_from_row(row)?)),
        None => Ok(None),
    }
}

impl SqliteStorage {
    pub fn upsert_review_item(&self, input: &UpsertReviewItemInput) -> Result<ReviewItem> {
        let normalized = input.normalized_and_validated()?;
        let now_ms = chrono::Utc::now().timestamp_millis();

        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;

        if let Some(tid) = normalized.thread_id {
            if !thread_exists(&tx, &tid)? {
                return Err(CoreError::ThreadNotFound(tid.to_string()));
            }
        }

        if let Some(ref dedupe_key) = normalized.dedupe_key {
            if let Some(mut existing) =
                fetch_review_item_by_dedupe(&tx, normalized.workspace_root.as_deref(), dedupe_key)?
            {
                let updated_at_ms = now_ms.max(existing.updated_at_ms);
                existing.kind = normalized.kind;
                existing.priority = normalized.priority;
                existing.title = normalized.title;
                existing.summary = normalized.summary;
                existing.target = normalized.target;
                existing.thread_id = normalized.thread_id;
                existing.source_agent = normalized.source_agent;
                existing.updated_at_ms = updated_at_ms;

                tx.execute(
                    "UPDATE review_items
                     SET kind = ?1,
                         priority = ?2,
                         title = ?3,
                         summary = ?4,
                         target = ?5,
                         thread_id = ?6,
                         source_agent = ?7,
                         updated_at_ms = ?8
                     WHERE id = ?9",
                    params![
                        existing.kind.as_str(),
                        existing.priority.as_str(),
                        existing.title,
                        existing.summary,
                        existing.target,
                        existing.thread_id.map(|t| t.to_string()),
                        existing.source_agent,
                        existing.updated_at_ms,
                        existing.id.to_string(),
                    ],
                )?;

                tx.commit()?;
                return Ok(existing);
            }
        }

        let item = ReviewItem {
            id: ReviewItemId::new_v7(),
            kind: normalized.kind,
            status: ReviewItemStatus::Pending,
            priority: normalized.priority,
            title: normalized.title,
            summary: normalized.summary,
            target: normalized.target,
            dedupe_key: normalized.dedupe_key,
            workspace_root: normalized.workspace_root,
            thread_id: normalized.thread_id,
            source_agent: normalized.source_agent,
            resolution_note: None,
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
            resolved_at_ms: None,
        };

        tx.execute(
            "INSERT INTO review_items (
                id, kind, status, priority, title, summary, target,
                dedupe_key, workspace_root, thread_id, source_agent,
                resolution_note, created_at_ms, updated_at_ms, resolved_at_ms
             ) VALUES (
                ?1, ?2, ?3, ?4, ?5, ?6, ?7,
                ?8, ?9, ?10, ?11,
                ?12, ?13, ?14, ?15
             )",
            params![
                item.id.to_string(),
                item.kind.as_str(),
                item.status.as_str(),
                item.priority.as_str(),
                item.title,
                item.summary,
                item.target,
                item.dedupe_key,
                item.workspace_root,
                item.thread_id.map(|t| t.to_string()),
                item.source_agent,
                item.resolution_note,
                item.created_at_ms,
                item.updated_at_ms,
                item.resolved_at_ms,
            ],
        )?;

        tx.commit()?;
        Ok(item)
    }

    pub fn get_review_item(&self, id: &ReviewItemId) -> Result<Option<ReviewItem>> {
        let conn = self.lock()?;
        fetch_review_item_by_id(&conn, id)
    }

    pub fn update_review_item(&self, input: &UpdateReviewItemInput) -> Result<ReviewItem> {
        let normalized = input.normalized_and_validated()?;
        let now_ms = chrono::Utc::now().timestamp_millis();

        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;

        let mut existing = fetch_review_item_by_id(&tx, &normalized.id)?
            .ok_or_else(|| CoreError::ReviewItemNotFound(normalized.id.to_string()))?;

        let updated_at_ms = now_ms.max(existing.updated_at_ms);
        if let Some(kind) = normalized.kind {
            existing.kind = kind;
        }
        if let Some(status) = normalized.status {
            existing.status = status;
            if status.is_terminal() {
                existing.resolved_at_ms = existing.resolved_at_ms.or(Some(updated_at_ms));
            } else {
                existing.resolved_at_ms = None;
                existing.resolution_note = None;
            }
        }
        if let Some(priority) = normalized.priority {
            existing.priority = priority;
        }
        if let Some(title) = normalized.title {
            existing.title = title;
        }
        if let Some(summary) = normalized.summary {
            existing.summary = summary;
        }
        if let Some(target) = normalized.target {
            existing.target = Some(target);
        }
        if let Some(source_agent) = normalized.source_agent {
            existing.source_agent = Some(source_agent);
        }
        existing.updated_at_ms = updated_at_ms;

        tx.execute(
            "UPDATE review_items
             SET kind = ?1,
                 status = ?2,
                 priority = ?3,
                 title = ?4,
                 summary = ?5,
                 target = ?6,
                 source_agent = ?7,
                 resolution_note = ?8,
                 updated_at_ms = ?9,
                 resolved_at_ms = ?10
             WHERE id = ?11",
            params![
                existing.kind.as_str(),
                existing.status.as_str(),
                existing.priority.as_str(),
                existing.title,
                existing.summary,
                existing.target,
                existing.source_agent,
                existing.resolution_note,
                existing.updated_at_ms,
                existing.resolved_at_ms,
                existing.id.to_string(),
            ],
        )?;

        tx.commit()?;
        Ok(existing)
    }

    pub fn resolve_review_item(&self, input: &ResolveReviewItemInput) -> Result<ReviewItem> {
        let normalized = input.normalized_and_validated()?;
        let now_ms = chrono::Utc::now().timestamp_millis();

        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;

        let mut existing = fetch_review_item_by_id(&tx, &normalized.id)?
            .ok_or_else(|| CoreError::ReviewItemNotFound(normalized.id.to_string()))?;

        let updated_at_ms = now_ms.max(existing.updated_at_ms);
        existing.status = normalized.status;
        existing.resolution_note = normalized.resolution_note;
        existing.updated_at_ms = updated_at_ms;
        existing.resolved_at_ms = Some(updated_at_ms);

        tx.execute(
            "UPDATE review_items
             SET status = ?1,
                 resolution_note = ?2,
                 updated_at_ms = ?3,
                 resolved_at_ms = ?4
             WHERE id = ?5",
            params![
                existing.status.as_str(),
                existing.resolution_note,
                existing.updated_at_ms,
                existing.resolved_at_ms,
                existing.id.to_string(),
            ],
        )?;

        tx.commit()?;
        Ok(existing)
    }

    pub fn list_review_items(&self, filter: &ReviewInboxFilter) -> Result<Vec<ReviewItem>> {
        let (normalized, limit) = filter.normalized_and_validated()?;
        let limit_i64 = i64::try_from(limit)
            .map_err(|_| CoreError::Validation(format!("limit exceeds i64::MAX: {limit}")))?;

        let mut conditions: Vec<&'static str> = Vec::new();
        let mut values: Vec<SqlValue> = Vec::new();

        if let Some(status) = normalized.status {
            conditions.push("status = ?");
            values.push(SqlValue::Text(status.as_str().to_string()));
        } else if !normalized.include_resolved {
            conditions.push("status IN ('pending', 'in_review')");
        }
        if let Some(kind) = normalized.kind {
            conditions.push("kind = ?");
            values.push(SqlValue::Text(kind.as_str().to_string()));
        }
        if let Some(priority) = normalized.priority {
            conditions.push("priority = ?");
            values.push(SqlValue::Text(priority.as_str().to_string()));
        }
        if let Some(workspace_root) = normalized.workspace_root {
            conditions.push("workspace_root = ?");
            values.push(SqlValue::Text(workspace_root));
        }
        if let Some(thread_id) = normalized.thread_id {
            conditions.push("thread_id = ?");
            values.push(SqlValue::Text(thread_id.to_string()));
        }

        let where_clause = if conditions.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", conditions.join(" AND "))
        };
        let sql = format!(
            "SELECT {REVIEW_ITEM_COLUMNS} FROM review_items
             {where_clause}
             ORDER BY CASE priority
                 WHEN 'critical' THEN 0
                 WHEN 'high' THEN 1
                 WHEN 'normal' THEN 2
                 ELSE 3
             END ASC, updated_at_ms DESC, id DESC
             LIMIT ?"
        );
        values.push(SqlValue::Integer(limit_i64));

        let conn = self.lock()?;
        let mut stmt = conn.prepare(&sql)?;
        let mut rows = stmt.query(params_from_iter(values))?;
        let mut items = Vec::new();
        while let Some(row) = rows.next()? {
            items.push(review_item_from_row(row)?);
        }
        Ok(items)
    }
}
