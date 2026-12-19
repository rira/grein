use rusqlite::{params, TransactionBehavior};

use crate::error::{CoreError, Result};
use crate::port::dto::{ExecutionSpan, SpanKind, SpanPhase};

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

impl SqliteStorage {
    pub fn upsert_execution_span(&self, span: &ExecutionSpan) -> Result<()> {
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
                   ORDER BY MAX(started_at_ms) DESC, trace_id DESC
                   LIMIT ?2
               )
             ORDER BY started_at_ms ASC, span_id ASC",
        )?;
        let mut rows = stmt.query(params![thread_id, limit])?;
        let mut spans = Vec::new();
        while let Some(row) = rows.next()? {
            spans.push(span_from_row(row)?);
        }
        Ok(spans)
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
                       ORDER BY MAX(started_at_ms) DESC, trace_id DESC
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
            let limit = i64::try_from(max_spans).unwrap_or(i64::MAX);
            tx.execute(
                "DELETE FROM execution_spans
                 WHERE thread_id = ?1
                   AND span_id NOT IN (
                       SELECT span_id
                       FROM execution_spans
                       WHERE thread_id = ?1
                       ORDER BY started_at_ms DESC, span_id DESC
                       LIMIT ?2
                   )",
                params![thread_id, limit],
            )?
        };

        tx.commit()?;
        Ok(turn_deleted + span_deleted)
    }
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use crate::model::{AuthorRole, ConversationNode, ThreadId};
    use crate::port::dto::{
        ExecutionSpan, SpanKind, SpanPhase, EXECUTION_SPAN_SCHEMA_VERSION,
    };
    use crate::port::outbound::SpanRepository;

    use super::*;

    fn setup_thread(storage: &SqliteStorage) -> String {
        let root = ConversationNode::new_root(AuthorRole::User, "root");
        storage.insert_node(&root).expect("insert root node");
        storage
            .create_thread(&root.id.0, &Uuid::now_v7())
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
        ExecutionSpan {
            schema_version: EXECUTION_SPAN_SCHEMA_VERSION.to_string(),
            trace_id: trace_id.to_string(),
            span_id: span_id.to_string(),
            parent_span_id: None,
            thread_id: thread_id.to_string(),
            kind: SpanKind::Tool,
            name: "Read".to_string(),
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

    #[test]
    fn upsert_updates_in_place_and_roundtrips_all_fields() {
        let storage = SqliteStorage::in_memory().expect("in-memory sqlite");
        assert!(storage.table_exists("execution_spans").expect("table check"));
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

        assert!(storage
            .list_execution_spans(&thread_id, 0)
            .expect("list 0 turns")
            .is_empty());

        let latest_two = storage
            .list_execution_spans(&thread_id, 2)
            .expect("list 2 turns");
        let ids: Vec<&str> = latest_two.iter().map(|s| s.span_id.as_str()).collect();
        assert_eq!(ids, vec!["s3a", "s3b", "s4"]);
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
        assert!(storage.delete_thread(&parsed_a).expect("delete thread_a"));

        assert!(storage
            .list_execution_spans(&thread_a, 10)
            .expect("list thread_a")
            .is_empty());
        assert_eq!(
            storage
                .list_execution_spans(&thread_b, 10)
                .expect("list thread_b")
                .len(),
            1
        );
    }

    #[test]
    fn prune_execution_spans_enforces_turn_and_span_caps_and_zero_bounds() {
        let storage = SqliteStorage::in_memory().expect("in-memory sqlite");
        let thread_id = setup_thread(&storage);

        for (trace, span, ts) in [
            ("t1", "s1", 100),
            ("t1", "s2", 110),
            ("t2", "s3", 200),
            ("t2", "s4", 210),
            ("t3", "s5", 300),
            ("t3", "s6", 310),
        ] {
            storage
                .upsert_execution_span(&make_span(
                    &thread_id,
                    trace,
                    span,
                    ts,
                    SpanPhase::Completed,
                ))
                .expect("upsert");
        }

        // First drop t1 via max_turns = 2 (2 deleted), then drop s3 via max_spans = 3 (1 deleted).
        let deleted = storage
            .prune_execution_spans(&thread_id, 2, 3)
            .expect("prune turns and spans");
        assert_eq!(deleted, 3);
        let remaining_ids: Vec<String> = storage
            .list_execution_spans(&thread_id, 10)
            .expect("list remaining")
            .into_iter()
            .map(|s| s.span_id)
            .collect();
        assert_eq!(remaining_ids, vec!["s4", "s5", "s6"]);

        let cleared_by_zero_spans = storage
            .prune_execution_spans(&thread_id, 10, 0)
            .expect("prune max_spans=0");
        assert_eq!(cleared_by_zero_spans, 3);
        assert!(storage
            .list_execution_spans(&thread_id, 10)
            .expect("empty after max_spans=0")
            .is_empty());

        storage
            .upsert_execution_span(&make_span(&thread_id, "t4", "s7", 400, SpanPhase::Running))
            .expect("upsert s7");
        let cleared_by_zero_turns = storage
            .prune_execution_spans(&thread_id, 0, 10)
            .expect("prune max_turns=0");
        assert_eq!(cleared_by_zero_turns, 1);
        assert!(storage
            .list_execution_spans(&thread_id, 10)
            .expect("empty after max_turns=0")
            .is_empty());
    }
}
