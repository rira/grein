use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};

use rusqlite::{params, params_from_iter, TransactionBehavior};

use crate::error::{CoreError, Result};
use crate::port::dto::{
    topological_order_spans, validate_schema_version, ExecutionSpan, SpanKind, SpanPhase,
};

use super::{conversion_error, SqliteStorage};

fn u64_to_i64(value: u64, field: &str) -> Result<i64> {
    i64::try_from(value)
        .map_err(|_| CoreError::Validation(format!("{field} exceeds i64::MAX: {value}")))
}

fn span_from_row(row: &rusqlite::Row<'_>) -> Result<ExecutionSpan> {
    let thread_id: String = row.get(0)?;
    let span_id: String = row.get(1)?;
    let trace_id: String = row.get(2)?;
    let parent_span_id: Option<String> = row.get(3)?;
    let schema_version: String = row.get(4)?;
    validate_schema_version(&schema_version)?;
    let kind_str: String = row.get(5)?;
    let name: String = row.get(6)?;
    let phase_str: String = row.get(7)?;
    let started_at_ms_raw: i64 = row.get(8)?;
    let ended_at_ms_raw: Option<i64> = row.get(9)?;
    let input_tokens_raw: Option<i64> = row.get(10)?;
    let output_tokens_raw: Option<i64> = row.get(11)?;
    let summary: Option<String> = row.get(12)?;
    let detail: Option<String> = row.get(13)?;
    let file_paths_json: Option<String> = row.get(14)?;
    let exit_code: Option<i32> = row.get(15)?;
    let error: Option<String> = row.get(16)?;

    let kind: SpanKind = kind_str.parse()?;
    let phase: SpanPhase = phase_str.parse()?;
    let started_at_ms = u64::try_from(started_at_ms_raw).map_err(|e| conversion_error(8, e))?;
    let ended_at_ms = ended_at_ms_raw
        .map(|v| u64::try_from(v).map_err(|e| conversion_error(9, e)))
        .transpose()?;
    let input_tokens = input_tokens_raw
        .map(|v| u64::try_from(v).map_err(|e| conversion_error(10, e)))
        .transpose()?;
    let output_tokens = output_tokens_raw
        .map(|v| u64::try_from(v).map_err(|e| conversion_error(11, e)))
        .transpose()?;
    let file_paths = match file_paths_json {
        Some(raw) if !raw.trim().is_empty() => serde_json::from_str::<Vec<String>>(&raw)?,
        _ => Vec::new(),
    };

    Ok(ExecutionSpan {
        schema_version,
        trace_id,
        span_id,
        parent_span_id,
        thread_id,
        kind,
        name,
        phase,
        started_at_ms,
        ended_at_ms,
        input_tokens,
        output_tokens,
        summary,
        detail,
        file_paths,
        exit_code,
        error,
    })
}

const SPAN_DELETE_BATCH_SIZE: usize = 500;

struct SpanPruneNode {
    span_id: String,
    parent_span_id: Option<String>,
    parent_idx: Option<usize>,
    is_turn: bool,
    started_at_ms: i64,
}

fn delete_spans_in_batches(
    tx: &rusqlite::Transaction<'_>,
    thread_id: &str,
    span_ids: &[String],
) -> Result<usize> {
    let mut deleted = 0usize;
    for chunk in span_ids.chunks(SPAN_DELETE_BATCH_SIZE) {
        let placeholders = (0..chunk.len())
            .map(|i| format!("?{}", i + 2))
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "DELETE FROM execution_spans
             WHERE thread_id = ?1
               AND span_id IN ({placeholders})"
        );
        deleted += tx.execute(
            &sql,
            params_from_iter(std::iter::once(thread_id).chain(chunk.iter().map(String::as_str))),
        )?;
    }
    Ok(deleted)
}

fn compute_leaf_first_prune_ids(nodes: &mut [SpanPruneNode], mut to_delete: usize) -> Vec<String> {
    if to_delete == 0 || nodes.is_empty() {
        return Vec::new();
    }
    let index_by_id: HashMap<String, usize> = nodes
        .iter()
        .enumerate()
        .map(|(idx, node)| (node.span_id.clone(), idx))
        .collect();
    let mut child_counts = vec![0usize; nodes.len()];
    for (idx, node) in nodes.iter_mut().enumerate() {
        if let Some(parent_id) = node.parent_span_id.as_deref() {
            if let Some(&parent_idx) = index_by_id.get(parent_id) {
                if parent_idx != idx {
                    node.parent_idx = Some(parent_idx);
                    child_counts[parent_idx] += 1;
                }
            }
        }
    }

    let mut leaf_heap: BinaryHeap<Reverse<(bool, i64, String, usize)>> = BinaryHeap::new();
    for (idx, node) in nodes.iter().enumerate() {
        if child_counts[idx] == 0 {
            leaf_heap.push(Reverse((
                node.is_turn,
                node.started_at_ms,
                node.span_id.clone(),
                idx,
            )));
        }
    }

    let mut deleted_flags = vec![false; nodes.len()];
    let mut non_turn_remaining = nodes.iter().filter(|n| !n.is_turn).count();
    let mut fallback_cursor = 0usize;
    let mut turn_fallback_cursor = 0usize;
    let mut ids_to_delete = Vec::with_capacity(to_delete.min(nodes.len()));
    while to_delete > 0 {
        let next_idx = if leaf_heap
            .peek()
            .is_some_and(|Reverse((is_turn, _, _, _))| !*is_turn)
            || non_turn_remaining == 0
        {
            if let Some(Reverse((_, _, _, idx))) = leaf_heap.pop() {
                idx
            } else {
                while turn_fallback_cursor < nodes.len() && deleted_flags[turn_fallback_cursor] {
                    turn_fallback_cursor += 1;
                }
                if turn_fallback_cursor >= nodes.len() {
                    break;
                }
                let idx = turn_fallback_cursor;
                turn_fallback_cursor += 1;
                idx
            }
        } else {
            while fallback_cursor < nodes.len()
                && (deleted_flags[fallback_cursor] || nodes[fallback_cursor].is_turn)
            {
                fallback_cursor += 1;
            }
            if fallback_cursor >= nodes.len() {
                break;
            }
            let idx = fallback_cursor;
            fallback_cursor += 1;
            idx
        };
        if deleted_flags[next_idx] {
            continue;
        }
        deleted_flags[next_idx] = true;
        if !nodes[next_idx].is_turn {
            non_turn_remaining = non_turn_remaining.saturating_sub(1);
        }
        ids_to_delete.push(nodes[next_idx].span_id.clone());
        to_delete -= 1;

        if let Some(parent_idx) = nodes[next_idx].parent_idx {
            child_counts[parent_idx] = child_counts[parent_idx].saturating_sub(1);
            if child_counts[parent_idx] == 0 && !deleted_flags[parent_idx] {
                let parent = &nodes[parent_idx];
                leaf_heap.push(Reverse((
                    parent.is_turn,
                    parent.started_at_ms,
                    parent.span_id.clone(),
                    parent_idx,
                )));
            }
        }
    }

    ids_to_delete
}

fn prune_excess_spans_tx(
    tx: &rusqlite::Transaction<'_>,
    thread_id: &str,
    max_spans: usize,
) -> Result<usize> {
    let mut trace_counts = Vec::new();
    let mut total_spans = 0usize;
    {
        let mut stmt = tx.prepare(
            "SELECT trace_id, COUNT(*)
             FROM execution_spans
             WHERE thread_id = ?1
             GROUP BY trace_id
             ORDER BY MIN(started_at_ms) ASC, trace_id ASC",
        )?;
        let mut rows = stmt.query(params![thread_id])?;
        while let Some(row) = rows.next()? {
            let trace_id: String = row.get(0)?;
            let count_raw: i64 = row.get(1)?;
            let count = usize::try_from(count_raw).unwrap_or(0);
            total_spans = total_spans.saturating_add(count);
            trace_counts.push((trace_id, count));
        }
    }

    let mut deleted = 0usize;
    let mut trace_count = trace_counts.len();
    for (trace_id, count) in trace_counts {
        if total_spans <= max_spans || trace_count <= 1 {
            break;
        }
        let removed = tx.execute(
            "DELETE FROM execution_spans WHERE thread_id = ?1 AND trace_id = ?2",
            params![thread_id, trace_id],
        )?;
        deleted += removed;
        total_spans = total_spans.saturating_sub(count);
        trace_count = trace_count.saturating_sub(1);
    }

    if total_spans > max_spans {
        let mut nodes = Vec::with_capacity(total_spans);
        {
            let mut stmt = tx.prepare(
                "SELECT span_id, parent_span_id, (kind = 'turn'), started_at_ms
                 FROM execution_spans
                 WHERE thread_id = ?1
                 ORDER BY started_at_ms ASC, span_id ASC",
            )?;
            let mut rows = stmt.query(params![thread_id])?;
            while let Some(row) = rows.next()? {
                let is_turn_int: i64 = row.get(2)?;
                nodes.push(SpanPruneNode {
                    span_id: row.get(0)?,
                    parent_span_id: row.get(1)?,
                    parent_idx: None,
                    is_turn: is_turn_int != 0,
                    started_at_ms: row.get(3)?,
                });
            }
        }
        let excess = total_spans.saturating_sub(max_spans);
        let ids_to_delete = compute_leaf_first_prune_ids(&mut nodes, excess);
        if !ids_to_delete.is_empty() {
            deleted += delete_spans_in_batches(tx, thread_id, &ids_to_delete)?;
        }
    }

    Ok(deleted)
}

impl SqliteStorage {
    pub fn upsert_execution_span(&self, span: &ExecutionSpan) -> Result<()> {
        validate_schema_version(&span.schema_version)?;
        let started_at_ms = u64_to_i64(span.started_at_ms, "started_at_ms")?;
        let ended_at_ms = span
            .ended_at_ms
            .map(|v| u64_to_i64(v, "ended_at_ms"))
            .transpose()?;
        let input_tokens = span
            .input_tokens
            .map(|v| u64_to_i64(v, "input_tokens"))
            .transpose()?;
        let output_tokens = span
            .output_tokens
            .map(|v| u64_to_i64(v, "output_tokens"))
            .transpose()?;
        let file_paths_json = if span.file_paths.is_empty() {
            None
        } else {
            Some(serde_json::to_string(&span.file_paths)?)
        };

        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO execution_spans (
                thread_id, span_id, trace_id, parent_span_id, schema_version,
                kind, name, phase, started_at_ms, ended_at_ms,
                input_tokens, output_tokens, summary, detail, file_paths_json,
                exit_code, error
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)
            ON CONFLICT(thread_id, span_id) DO UPDATE SET
                trace_id = excluded.trace_id,
                parent_span_id = excluded.parent_span_id,
                schema_version = excluded.schema_version,
                kind = excluded.kind,
                name = excluded.name,
                phase = excluded.phase,
                started_at_ms = excluded.started_at_ms,
                ended_at_ms = excluded.ended_at_ms,
                input_tokens = excluded.input_tokens,
                output_tokens = excluded.output_tokens,
                summary = excluded.summary,
                detail = excluded.detail,
                file_paths_json = excluded.file_paths_json,
                exit_code = excluded.exit_code,
                error = excluded.error",
            params![
                span.thread_id,
                span.span_id,
                span.trace_id,
                span.parent_span_id,
                span.schema_version,
                span.kind.as_str(),
                span.name,
                span.phase.as_str(),
                started_at_ms,
                ended_at_ms,
                input_tokens,
                output_tokens,
                span.summary,
                span.detail,
                file_paths_json,
                span.exit_code,
                span.error,
            ],
        )?;
        Ok(())
    }

    pub fn list_execution_spans(
        &self,
        thread_id: &str,
        max_turns: usize,
    ) -> Result<Vec<ExecutionSpan>> {
        if max_turns == 0 {
            return Ok(Vec::new());
        }
        let limit = i64::try_from(max_turns).unwrap_or(i64::MAX);
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT
                thread_id, span_id, trace_id, parent_span_id, schema_version,
                kind, name, phase, started_at_ms, ended_at_ms,
                input_tokens, output_tokens, summary, detail, file_paths_json,
                exit_code, error
             FROM execution_spans
             WHERE thread_id = ?1
               AND trace_id IN (
                   SELECT trace_id
                   FROM execution_spans
                   WHERE thread_id = ?1
                   GROUP BY trace_id
                   ORDER BY MIN(started_at_ms) DESC, trace_id DESC
                   LIMIT ?2
               )
             ORDER BY started_at_ms ASC, (parent_span_id IS NOT NULL) ASC, span_id ASC",
        )?;
        let mut rows = stmt.query(params![thread_id, limit])?;
        let mut spans = Vec::new();
        while let Some(row) = rows.next()? {
            spans.push(span_from_row(row)?);
        }
        Ok(topological_order_spans(spans))
    }

    pub fn delete_execution_spans_by_parent(
        &self,
        thread_id: &str,
        parent_span_id: &str,
    ) -> Result<usize> {
        let conn = self.lock()?;
        let deleted = conn.execute(
            "DELETE FROM execution_spans WHERE thread_id = ?1 AND parent_span_id = ?2",
            params![thread_id, parent_span_id],
        )?;
        Ok(deleted)
    }

    pub fn prune_execution_spans(
        &self,
        thread_id: &str,
        max_turns: usize,
        max_spans: usize,
    ) -> Result<usize> {
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;

        let turn_deleted = if max_turns == 0 {
            tx.execute(
                "DELETE FROM execution_spans WHERE thread_id = ?1",
                params![thread_id],
            )?
        } else {
            let limit = i64::try_from(max_turns).unwrap_or(i64::MAX);
            tx.execute(
                "DELETE FROM execution_spans
                 WHERE thread_id = ?1
                   AND trace_id NOT IN (
                       SELECT trace_id
                       FROM execution_spans
                       WHERE thread_id = ?1
                       GROUP BY trace_id
                       ORDER BY MIN(started_at_ms) DESC, trace_id DESC
                       LIMIT ?2
                   )",
                params![thread_id, limit],
            )?
        };

        let span_deleted = if max_spans == 0 {
            tx.execute(
                "DELETE FROM execution_spans WHERE thread_id = ?1",
                params![thread_id],
            )?
        } else {
            prune_excess_spans_tx(&tx, thread_id, max_spans)?
        };

        tx.commit()?;
        Ok(turn_deleted + span_deleted)
    }
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use crate::model::{AuthorRole, ConversationNode, ThreadId};
    use crate::port::dto::{ExecutionSpan, SpanKind, SpanPhase, EXECUTION_SPAN_SCHEMA_VERSION};
    use crate::port::outbound::SpanRepository;

    use super::*;

    fn setup_thread(storage: &SqliteStorage) -> String {
        let root = ConversationNode::new_root(AuthorRole::User, "root");
        storage.insert_node(&root).expect("insert root node");
        storage
            .create_thread(root.id.0, Uuid::now_v7())
            .expect("create thread")
            .to_string()
    }

    fn make_span(
        thread_id: &str,
        trace_id: &str,
        span_id: &str,
        started_at_ms: u64,
        phase: SpanPhase,
    ) -> ExecutionSpan {
        make_span_with(
            thread_id,
            trace_id,
            span_id,
            None,
            SpanKind::Tool,
            started_at_ms,
            phase,
        )
    }

    fn make_span_with(
        thread_id: &str,
        trace_id: &str,
        span_id: &str,
        parent_span_id: Option<&str>,
        kind: SpanKind,
        started_at_ms: u64,
        phase: SpanPhase,
    ) -> ExecutionSpan {
        ExecutionSpan {
            schema_version: EXECUTION_SPAN_SCHEMA_VERSION.to_string(),
            trace_id: trace_id.to_string(),
            span_id: span_id.to_string(),
            parent_span_id: parent_span_id.map(str::to_string),
            thread_id: thread_id.to_string(),
            kind,
            name: kind.as_str().to_string(),
            phase,
            started_at_ms,
            ended_at_ms: None,
            input_tokens: None,
            output_tokens: None,
            summary: None,
            detail: None,
            file_paths: Vec::new(),
            exit_code: None,
            error: None,
        }
    }

    fn span_ids(storage: &SqliteStorage, thread_id: &str, max_turns: usize) -> Vec<String> {
        storage
            .list_execution_spans(thread_id, max_turns)
            .expect("list spans")
            .into_iter()
            .map(|s| s.span_id)
            .collect()
    }

    #[test]
    fn upsert_updates_in_place_and_roundtrips_all_fields() {
        let storage = SqliteStorage::in_memory().expect("in-memory sqlite");
        assert!(storage
            .table_exists("execution_spans")
            .expect("table check"));
        let thread_id = setup_thread(&storage);

        let repo: &dyn SpanRepository = &storage;
        let mut span = ExecutionSpan {
            schema_version: EXECUTION_SPAN_SCHEMA_VERSION.to_string(),
            trace_id: "trace-1".to_string(),
            span_id: "span-1".to_string(),
            parent_span_id: Some("span-0".to_string()),
            thread_id: thread_id.clone(),
            kind: SpanKind::Shell,
            name: "cargo test".to_string(),
            phase: SpanPhase::Running,
            started_at_ms: 1_000,
            ended_at_ms: None,
            input_tokens: Some(12),
            output_tokens: None,
            summary: Some("running".to_string()),
            detail: Some("cargo test -p grein-core".to_string()),
            file_paths: vec!["Cargo.toml".to_string(), "src/lib.rs".to_string()],
            exit_code: None,
            error: None,
        };
        repo.upsert_execution_span(&span).expect("insert span");

        span.phase = SpanPhase::Failed;
        span.ended_at_ms = Some(2_500);
        span.output_tokens = Some(88);
        span.summary = Some("failed".to_string());
        span.exit_code = Some(101);
        span.error = Some("compilation failed".to_string());
        repo.upsert_execution_span(&span).expect("update span");

        let listed = repo
            .list_execution_spans(&thread_id, 10)
            .expect("list spans");
        assert_eq!(listed, vec![span]);
    }

    #[test]
    fn list_execution_spans_respects_turn_cap_and_ordering() {
        let storage = SqliteStorage::in_memory().expect("in-memory sqlite");
        let thread_id = setup_thread(&storage);

        let spans = [
            make_span(&thread_id, "t1", "s1", 100, SpanPhase::Completed),
            make_span(&thread_id, "t1", "s2", 150, SpanPhase::Completed),
            make_span(&thread_id, "t2", "s3b", 200, SpanPhase::Completed),
            make_span(&thread_id, "t2", "s3a", 200, SpanPhase::Completed),
            make_span(&thread_id, "t3", "s4", 300, SpanPhase::Running),
        ];
        for s in &spans {
            storage.upsert_execution_span(s).expect("upsert");
        }

        assert!(span_ids(&storage, &thread_id, 0).is_empty());
        assert_eq!(span_ids(&storage, &thread_id, 2), vec!["s3a", "s3b", "s4"]);
    }

    #[test]
    fn list_execution_spans_orders_multi_level_same_ms_parent_before_child() {
        let storage = SqliteStorage::in_memory().expect("in-memory sqlite");
        let thread_id = setup_thread(&storage);

        let turn = make_span_with(
            &thread_id,
            "t1",
            "z-turn",
            None,
            SpanKind::Turn,
            500,
            SpanPhase::Running,
        );
        let sub = make_span_with(
            &thread_id,
            "t1",
            "m-sub",
            Some("z-turn"),
            SpanKind::Subagent,
            500,
            SpanPhase::Running,
        );
        let tool = make_span_with(
            &thread_id,
            "t1",
            "a-tool",
            Some("m-sub"),
            SpanKind::Tool,
            500,
            SpanPhase::Completed,
        );
        for span in [&tool, &sub, &turn] {
            storage.upsert_execution_span(span).expect("upsert");
        }

        assert_eq!(
            span_ids(&storage, &thread_id, 10),
            vec!["z-turn", "m-sub", "a-tool"]
        );
    }

    #[test]
    fn delete_execution_spans_by_parent_deletes_direct_children_only() {
        let storage = SqliteStorage::in_memory().expect("in-memory sqlite");
        let thread_a = setup_thread(&storage);
        let thread_b = setup_thread(&storage);

        let spans = [
            make_span_with(
                &thread_a,
                "t1",
                "p-a",
                None,
                SpanKind::Subagent,
                100,
                SpanPhase::Running,
            ),
            make_span_with(
                &thread_a,
                "t1",
                "c-1",
                Some("p-a"),
                SpanKind::Tool,
                110,
                SpanPhase::Completed,
            ),
            make_span_with(
                &thread_a,
                "t1",
                "c-2",
                Some("p-a"),
                SpanKind::Tool,
                120,
                SpanPhase::Completed,
            ),
            make_span_with(
                &thread_a,
                "t1",
                "s-other",
                Some("p-b"),
                SpanKind::Tool,
                130,
                SpanPhase::Completed,
            ),
            make_span_with(
                &thread_b,
                "t1",
                "c-other-thread",
                Some("p-a"),
                SpanKind::Tool,
                110,
                SpanPhase::Completed,
            ),
        ];
        for span in &spans {
            storage.upsert_execution_span(span).expect("upsert");
        }

        let repo: &dyn SpanRepository = &storage;
        assert_eq!(
            repo.delete_execution_spans_by_parent(&thread_a, "p-a")
                .expect("delete children"),
            2
        );
        assert_eq!(span_ids(&storage, &thread_a, 10), vec!["p-a", "s-other"]);
        assert_eq!(span_ids(&storage, &thread_b, 10), vec!["c-other-thread"]);
    }

    #[test]
    fn list_execution_spans_rejects_unsupported_schema_version() {
        let storage = SqliteStorage::in_memory().expect("in-memory sqlite");
        let thread_id = setup_thread(&storage);
        {
            let conn = storage.lock().expect("lock sqlite");
            conn.execute(
                "INSERT INTO execution_spans (
                    thread_id, span_id, trace_id, parent_span_id, schema_version,
                    kind, name, phase, started_at_ms
                ) VALUES (?1, ?2, ?3, NULL, ?4, 'tool', 'Read', 'completed', 100)",
                params![thread_id, "bad-s1", "t1", "grein.span/v99"],
            )
            .expect("insert unsupported schema_version row");
        }
        assert!(storage.list_execution_spans(&thread_id, 10).is_err());
    }

    #[test]
    fn upsert_execution_span_rejects_unsupported_schema_version() {
        let storage = SqliteStorage::in_memory().expect("in-memory sqlite");
        let thread_id = setup_thread(&storage);
        let mut span = make_span(&thread_id, "t1", "bad-write", 100, SpanPhase::Completed);
        span.schema_version = "grein.span/v99".to_string();

        let err = storage
            .upsert_execution_span(&span)
            .expect_err("reject unsupported schema_version");
        assert!(matches!(err, CoreError::Validation(_)));
        assert!(span_ids(&storage, &thread_id, 10).is_empty());
    }

    #[test]
    fn delete_thread_cascades_to_execution_spans() {
        let storage = SqliteStorage::in_memory().expect("in-memory sqlite");
        let thread_a = setup_thread(&storage);
        let thread_b = setup_thread(&storage);

        storage
            .upsert_execution_span(&make_span(&thread_a, "t1", "sa", 100, SpanPhase::Completed))
            .expect("upsert thread_a");
        storage
            .upsert_execution_span(&make_span(&thread_b, "t1", "sb", 100, SpanPhase::Completed))
            .expect("upsert thread_b");

        let parsed_a = ThreadId(Uuid::parse_str(&thread_a).expect("uuid"));
        assert!(storage.delete_thread(parsed_a).expect("delete thread_a"));
        assert!(span_ids(&storage, &thread_a, 10).is_empty());
        assert_eq!(span_ids(&storage, &thread_b, 10), vec!["sb"]);
    }

    #[test]
    fn prune_execution_spans_enforces_turn_and_span_caps_and_zero_bounds() {
        let storage = SqliteStorage::in_memory().expect("in-memory sqlite");
        let thread_id = setup_thread(&storage);

        // (a) Multi-turn pruning drops whole oldest traces without orphaning children.
        for (trace, parent_id, child_id, ts) in [
            ("t1", "p1", "c1", 100),
            ("t2", "p2", "c2", 200),
            ("t3", "p3", "c3", 300),
        ] {
            let parent = make_span_with(
                &thread_id,
                trace,
                parent_id,
                None,
                SpanKind::Turn,
                ts,
                SpanPhase::Completed,
            );
            let child = make_span_with(
                &thread_id,
                trace,
                child_id,
                Some(parent_id),
                SpanKind::Tool,
                ts + 10,
                SpanPhase::Completed,
            );
            storage
                .upsert_execution_span(&parent)
                .expect("upsert parent");
            storage.upsert_execution_span(&child).expect("upsert child");
        }

        assert_eq!(
            storage
                .prune_execution_spans(&thread_id, 2, 3)
                .expect("prune turns/spans"),
            4
        );
        assert_eq!(span_ids(&storage, &thread_id, 10), vec!["p3", "c3"]);

        // (c) 0-bound clear via max_spans = 0.
        assert_eq!(
            storage
                .prune_execution_spans(&thread_id, 10, 0)
                .expect("prune max_spans=0"),
            2
        );
        assert!(span_ids(&storage, &thread_id, 10).is_empty());

        // (b) Single-trace leaf-first overflow pruning keeps ancestor Turn and Subagent intact.
        let t4 = [
            make_span_with(
                &thread_id,
                "t4",
                "t4-turn",
                None,
                SpanKind::Turn,
                400,
                SpanPhase::Running,
            ),
            make_span_with(
                &thread_id,
                "t4",
                "t4-sub",
                Some("t4-turn"),
                SpanKind::Subagent,
                410,
                SpanPhase::Running,
            ),
            make_span_with(
                &thread_id,
                "t4",
                "t4-tool1",
                Some("t4-sub"),
                SpanKind::Tool,
                420,
                SpanPhase::Completed,
            ),
            make_span_with(
                &thread_id,
                "t4",
                "t4-tool2",
                Some("t4-sub"),
                SpanKind::Tool,
                430,
                SpanPhase::Completed,
            ),
        ];
        for span in &t4 {
            storage.upsert_execution_span(span).expect("upsert t4");
        }
        assert_eq!(
            storage
                .prune_execution_spans(&thread_id, 10, 2)
                .expect("prune overflow"),
            2
        );
        assert_eq!(
            span_ids(&storage, &thread_id, 10),
            vec!["t4-turn", "t4-sub"]
        );

        // (c) 0-bound clear via max_turns = 0.
        assert_eq!(
            storage
                .prune_execution_spans(&thread_id, 0, 10)
                .expect("prune max_turns=0"),
            2
        );
        assert!(span_ids(&storage, &thread_id, 10).is_empty());
    }

    #[test]
    fn prune_execution_spans_batches_large_single_trace_exceeding_chunk_size() {
        let storage = SqliteStorage::in_memory().expect("in-memory sqlite");
        let thread_id = setup_thread(&storage);

        let turn = make_span_with(
            &thread_id,
            "t-big",
            "turn-root",
            None,
            SpanKind::Turn,
            100,
            SpanPhase::Running,
        );
        storage.upsert_execution_span(&turn).expect("insert turn");

        let total_tools = SPAN_DELETE_BATCH_SIZE + 99;
        for i in 0..total_tools {
            let span = make_span_with(
                &thread_id,
                "t-big",
                &format!("tool-{i:04}"),
                Some("turn-root"),
                SpanKind::Tool,
                200 + i as u64,
                SpanPhase::Completed,
            );
            storage.upsert_execution_span(&span).expect("insert tool");
        }

        let removed = storage
            .prune_execution_spans(&thread_id, 10, 5)
            .expect("batch prune");
        assert_eq!(removed, total_tools + 1 - 5);

        let remaining = span_ids(&storage, &thread_id, 10);
        assert_eq!(remaining.len(), 5);
        assert_eq!(remaining[0], "turn-root");
        assert!(remaining.contains(&format!("tool-{:04}", total_tools - 1)));
    }

    #[test]
    fn prune_execution_spans_handles_cyclic_parent_refs_via_non_turn_fallback() {
        let storage = SqliteStorage::in_memory().expect("in-memory sqlite");
        let thread_id = setup_thread(&storage);

        let turn = make_span_with(
            &thread_id,
            "t-cyc",
            "turn-cyc",
            None,
            SpanKind::Turn,
            100,
            SpanPhase::Running,
        );
        let cyc_a = make_span_with(
            &thread_id,
            "t-cyc",
            "cyc-a",
            Some("cyc-b"),
            SpanKind::Tool,
            110,
            SpanPhase::Completed,
        );
        let cyc_b = make_span_with(
            &thread_id,
            "t-cyc",
            "cyc-b",
            Some("cyc-a"),
            SpanKind::Tool,
            120,
            SpanPhase::Completed,
        );
        for span in [&turn, &cyc_a, &cyc_b] {
            storage.upsert_execution_span(span).expect("insert cyclic");
        }

        let removed = storage
            .prune_execution_spans(&thread_id, 10, 2)
            .expect("prune cycle");
        assert_eq!(removed, 1);
        assert_eq!(
            span_ids(&storage, &thread_id, 10),
            vec!["turn-cyc", "cyc-b"]
        );
    }
}

#[cfg(test)]
#[path = "tests_spans.rs"]
mod tests_spans;
