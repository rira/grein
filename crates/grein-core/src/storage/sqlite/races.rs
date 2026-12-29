use std::collections::HashMap;

use rusqlite::{params, params_from_iter, Connection, TransactionBehavior};
use serde::de::DeserializeOwned;

use crate::error::{CoreError, Result};
use crate::model::{NodeId, RaceId, ThreadId};
use crate::port::dto::{
    LiveThreadPhase, RaceApplyPreflight, RaceResolutionMode, RaceSnapshot, RaceStatus,
    RacerSnapshot, RacerStatus,
};

use super::{conversion_error, ensure_node_exists, parse_uuid, SqliteStorage};

const MAX_RACER_SLOTS: u8 = 3;
const MAX_LIST_RACES_LIMIT: i64 = 1_000;
const RACER_BATCH_CHUNK_SIZE: usize = 500;

const SESSION_COLUMNS: &str =
    "id, parent_thread_id, fork_node_id, prompt, workspace_root, base_cwd, \
    base_ref, base_branch, base_dirty, status, winner_thread_id, resolution_mode, \
    created_at_ms, resolved_at_ms";

const RACER_COLUMNS: &str =
    "slot, thread_id, provider_id, model_override, effort_override, label, \
    worktree_path, branch_name, status, live_phase_json, started_at_ms, ended_at_ms, elapsed_ms, \
    files_changed, insertions, deletions, input_tokens, output_tokens, preflight_json, error";

fn u64_to_i64(value: u64, field: &str) -> Result<i64> {
    i64::try_from(value)
        .map_err(|_| CoreError::Validation(format!("{field} exceeds i64::MAX: {value}")))
}

fn usize_to_i64(value: usize, field: &str) -> Result<i64> {
    i64::try_from(value)
        .map_err(|_| CoreError::Validation(format!("{field} exceeds i64::MAX: {value}")))
}

fn i64_to_u64(idx: usize, value: i64) -> Result<u64> {
    u64::try_from(value).map_err(|e| conversion_error(idx, e))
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

fn race_session_from_row(row: &rusqlite::Row<'_>) -> Result<RaceSnapshot> {
    let id_str: String = row.get(0)?;
    let parent_thread_id_str: String = row.get(1)?;
    let fork_node_id_str: String = row.get(2)?;
    let prompt: String = row.get(3)?;
    let workspace_root: String = row.get(4)?;
    let base_cwd: String = row.get(5)?;
    let base_ref: Option<String> = row.get(6)?;
    let base_branch: Option<String> = row.get(7)?;
    let base_dirty_int: i64 = row.get(8)?;
    let status_str: String = row.get(9)?;
    let winner_thread_id_str: Option<String> = row.get(10)?;
    let resolution_mode_str: Option<String> = row.get(11)?;
    let created_at_ms: i64 = row.get(12)?;
    let resolved_at_ms: Option<i64> = row.get(13)?;

    let id = RaceId(parse_uuid(0, &id_str)?);
    let parent_thread_id = ThreadId(parse_uuid(1, &parent_thread_id_str)?);
    let fork_node_id = NodeId(parse_uuid(2, &fork_node_id_str)?);
    let status: RaceStatus = status_str.parse()?;
    let winner_thread_id = match winner_thread_id_str {
        Some(s) if !s.trim().is_empty() => Some(ThreadId(parse_uuid(10, s.trim())?)),
        _ => None,
    };
    let resolution_mode = match resolution_mode_str {
        Some(s) if !s.trim().is_empty() => Some(s.trim().parse::<RaceResolutionMode>()?),
        _ => None,
    };

    Ok(RaceSnapshot {
        id,
        parent_thread_id,
        fork_node_id,
        prompt,
        workspace_root,
        base_cwd,
        base_ref,
        base_branch,
        base_dirty: base_dirty_int != 0,
        status,
        winner_thread_id,
        resolution_mode,
        created_at_ms,
        resolved_at_ms,
        racers: Vec::new(),
    })
}

fn deserialize_optional_json<T: DeserializeOwned>(
    raw: Option<String>,
    column: &str,
    thread_id: &str,
) -> Option<T> {
    let raw = raw?;
    if raw.trim().is_empty() {
        return None;
    }
    match serde_json::from_str::<T>(&raw) {
        Ok(value) => Some(value),
        Err(err) => {
            tracing::warn!(
                column,
                thread_id,
                error = %err,
                "Ignoring corrupt optional race JSON payload"
            );
            None
        }
    }
}

fn racer_from_row_at(row: &rusqlite::Row<'_>, offset: usize) -> Result<RacerSnapshot> {
    let slot_raw: i64 = row.get(offset)?;
    let thread_id_str: String = row.get(offset + 1)?;
    let provider_id: Option<String> = row.get(offset + 2)?;
    let model_override: Option<String> = row.get(offset + 3)?;
    let effort_override: Option<String> = row.get(offset + 4)?;
    let label: Option<String> = row.get(offset + 5)?;
    let worktree_path: Option<String> = row.get(offset + 6)?;
    let branch_name: Option<String> = row.get(offset + 7)?;
    let status_str: String = row.get(offset + 8)?;
    let live_phase_json: Option<String> = row.get(offset + 9)?;
    let started_at_ms: Option<i64> = row.get(offset + 10)?;
    let ended_at_ms: Option<i64> = row.get(offset + 11)?;
    let elapsed_ms_raw: Option<i64> = row.get(offset + 12)?;
    let files_changed_raw: i64 = row.get(offset + 13)?;
    let insertions_raw: i64 = row.get(offset + 14)?;
    let deletions_raw: i64 = row.get(offset + 15)?;
    let input_tokens_raw: i64 = row.get(offset + 16)?;
    let output_tokens_raw: i64 = row.get(offset + 17)?;
    let preflight_json: Option<String> = row.get(offset + 18)?;
    let error: Option<String> = row.get(offset + 19)?;

    let slot = u8::try_from(slot_raw).map_err(|e| conversion_error(offset, e))?;
    let thread_id = ThreadId(parse_uuid(offset + 1, &thread_id_str)?);
    let status: RacerStatus = status_str.parse()?;
    let live_phase = deserialize_optional_json::<LiveThreadPhase>(
        live_phase_json,
        "live_phase_json",
        &thread_id_str,
    );
    let elapsed_ms = elapsed_ms_raw
        .map(|v| i64_to_u64(offset + 12, v))
        .transpose()?;
    let files_changed = i64_to_usize(offset + 13, files_changed_raw)?;
    let insertions = i64_to_usize(offset + 14, insertions_raw)?;
    let deletions = i64_to_usize(offset + 15, deletions_raw)?;
    let input_tokens = i64_to_u64(offset + 16, input_tokens_raw)?;
    let output_tokens = i64_to_u64(offset + 17, output_tokens_raw)?;
    let preflight = deserialize_optional_json::<RaceApplyPreflight>(
        preflight_json,
        "preflight_json",
        &thread_id_str,
    );

    Ok(RacerSnapshot {
        slot,
        thread_id,
        provider_id,
        model_override,
        effort_override,
        label,
        worktree_path,
        branch_name,
        status,
        live_phase,
        started_at_ms,
        ended_at_ms,
        elapsed_ms,
        files_changed,
        insertions,
        deletions,
        input_tokens,
        output_tokens,
        preflight,
        error,
    })
}

fn racer_from_row(row: &rusqlite::Row<'_>) -> Result<RacerSnapshot> {
    racer_from_row_at(row, 0)
}

fn hydrate_racers_for_races(conn: &Connection, races: &mut [RaceSnapshot]) -> Result<()> {
    if races.is_empty() {
        return Ok(());
    }
    let mut index_by_id: HashMap<String, usize> = HashMap::with_capacity(races.len());
    let mut race_ids: Vec<String> = Vec::with_capacity(races.len());
    for (idx, race) in races.iter().enumerate() {
        let id = race.id.to_string();
        index_by_id.insert(id.clone(), idx);
        race_ids.push(id);
    }

    for chunk in race_ids.chunks(RACER_BATCH_CHUNK_SIZE) {
        let placeholders = vec!["?"; chunk.len()].join(", ");
        let sql = format!(
            "SELECT race_id, {RACER_COLUMNS}
             FROM race_racers
             WHERE race_id IN ({placeholders})
             ORDER BY race_id ASC, slot ASC"
        );
        let mut stmt = conn.prepare(&sql)?;
        let mut rows = stmt.query(params_from_iter(chunk.iter().map(String::as_str)))?;
        while let Some(row) = rows.next()? {
            let race_id_str: String = row.get(0)?;
            let racer = racer_from_row_at(row, 1)?;
            if let Some(&idx) = index_by_id.get(&race_id_str) {
                races[idx].racers.push(racer);
            }
        }
    }
    Ok(())
}

fn load_racers_for_race(conn: &Connection, race_id: &RaceId) -> Result<Vec<RacerSnapshot>> {
    let sql =
        format!("SELECT {RACER_COLUMNS} FROM race_racers WHERE race_id = ?1 ORDER BY slot ASC");
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query(params![race_id.to_string()])?;
    let mut racers = Vec::new();
    while let Some(row) = rows.next()? {
        racers.push(racer_from_row(row)?);
    }
    Ok(racers)
}

fn load_race_by_id(conn: &Connection, race_id: &RaceId) -> Result<Option<RaceSnapshot>> {
    let sql = format!("SELECT {SESSION_COLUMNS} FROM race_sessions WHERE id = ?1");
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query(params![race_id.to_string()])?;
    let Some(row) = rows.next()? else {
        return Ok(None);
    };
    let mut race = race_session_from_row(row)?;
    race.racers = load_racers_for_race(conn, &race.id)?;
    Ok(Some(race))
}

struct PreparedRacer<'a> {
    racer: &'a RacerSnapshot,
    live_phase_json: Option<String>,
    elapsed_ms: Option<i64>,
    files_changed: i64,
    insertions: i64,
    deletions: i64,
    input_tokens: i64,
    output_tokens: i64,
    preflight_json: Option<String>,
}

fn prepare_racers<'a>(racers: &'a [RacerSnapshot]) -> Result<Vec<PreparedRacer<'a>>> {
    let mut prepared = Vec::with_capacity(racers.len());
    for racer in racers {
        if racer.slot >= MAX_RACER_SLOTS {
            return Err(CoreError::Validation(format!(
                "racer slot {} out of bounds (expected 0..{MAX_RACER_SLOTS})",
                racer.slot
            )));
        }
        let live_phase_json = racer
            .live_phase
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;
        let preflight_json = racer
            .preflight
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;
        prepared.push(PreparedRacer {
            racer,
            live_phase_json,
            elapsed_ms: racer
                .elapsed_ms
                .map(|v| u64_to_i64(v, "elapsed_ms"))
                .transpose()?,
            files_changed: usize_to_i64(racer.files_changed, "files_changed")?,
            insertions: usize_to_i64(racer.insertions, "insertions")?,
            deletions: usize_to_i64(racer.deletions, "deletions")?,
            input_tokens: u64_to_i64(racer.input_tokens, "input_tokens")?,
            output_tokens: u64_to_i64(racer.output_tokens, "output_tokens")?,
            preflight_json,
        });
    }
    Ok(prepared)
}

impl SqliteStorage {
    pub fn upsert_race(&self, race: &RaceSnapshot) -> Result<()> {
        let prepared_racers = prepare_racers(&race.racers)?;
        let resolution_mode = race.resolution_mode.map(|m| m.as_str().to_string());
        let race_id_str = race.id.to_string();

        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;

        if !thread_exists(&tx, &race.parent_thread_id)? {
            return Err(CoreError::ThreadNotFound(race.parent_thread_id.to_string()));
        }
        ensure_node_exists(&tx, &race.fork_node_id.0)?;

        let persisted_winner = match race.winner_thread_id {
            Some(winner_id) if thread_exists(&tx, &winner_id)? => Some(winner_id.to_string()),
            Some(missing_winner) => {
                tracing::debug!(
                    race_id = %race.id,
                    winner_thread_id = %missing_winner,
                    "omitting missing winner_thread_id while persisting race session"
                );
                None
            }
            None => None,
        };

        tx.execute(
            "INSERT INTO race_sessions (
                id, parent_thread_id, fork_node_id, prompt, workspace_root, base_cwd,
                base_ref, base_branch, base_dirty, status, winner_thread_id,
                resolution_mode, created_at_ms, resolved_at_ms
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
             ON CONFLICT(id) DO UPDATE SET
                parent_thread_id = excluded.parent_thread_id,
                fork_node_id = excluded.fork_node_id,
                prompt = excluded.prompt,
                workspace_root = excluded.workspace_root,
                base_cwd = excluded.base_cwd,
                base_ref = excluded.base_ref,
                base_branch = excluded.base_branch,
                base_dirty = excluded.base_dirty,
                status = excluded.status,
                winner_thread_id = excluded.winner_thread_id,
                resolution_mode = excluded.resolution_mode,
                created_at_ms = excluded.created_at_ms,
                resolved_at_ms = excluded.resolved_at_ms",
            params![
                race_id_str,
                race.parent_thread_id.to_string(),
                race.fork_node_id.to_string(),
                race.prompt,
                race.workspace_root,
                race.base_cwd,
                race.base_ref,
                race.base_branch,
                i64::from(race.base_dirty),
                race.status.as_str(),
                persisted_winner,
                resolution_mode,
                race.created_at_ms,
                race.resolved_at_ms,
            ],
        )?;

        tx.execute(
            "DELETE FROM race_racers WHERE race_id = ?1",
            params![race_id_str],
        )?;

        {
            let mut insert_stmt = tx.prepare(
                "INSERT INTO race_racers (
                    race_id, slot, thread_id, provider_id, model_override, effort_override,
                    label, worktree_path, branch_name, status, live_phase_json,
                    started_at_ms, ended_at_ms, elapsed_ms, files_changed, insertions,
                    deletions, input_tokens, output_tokens, preflight_json, error
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21)",
            )?;

            for item in &prepared_racers {
                let racer = item.racer;
                if !thread_exists(&tx, &racer.thread_id)? {
                    tracing::debug!(
                        race_id = %race.id,
                        racer_thread_id = %racer.thread_id,
                        slot = racer.slot,
                        "skipping racer row for deleted or missing thread"
                    );
                    continue;
                }
                insert_stmt.execute(params![
                    race_id_str,
                    i64::from(racer.slot),
                    racer.thread_id.to_string(),
                    racer.provider_id,
                    racer.model_override,
                    racer.effort_override,
                    racer.label,
                    racer.worktree_path,
                    racer.branch_name,
                    racer.status.as_str(),
                    item.live_phase_json,
                    racer.started_at_ms,
                    racer.ended_at_ms,
                    item.elapsed_ms,
                    item.files_changed,
                    item.insertions,
                    item.deletions,
                    item.input_tokens,
                    item.output_tokens,
                    item.preflight_json,
                    racer.error,
                ])?;
            }
        }

        tx.commit()?;
        Ok(())
    }

    pub fn get_race(&self, race_id: &RaceId) -> Result<Option<RaceSnapshot>> {
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        load_race_by_id(&tx, race_id)
    }

    pub fn list_races_for_workspace(&self, workspace_root: &str) -> Result<Vec<RaceSnapshot>> {
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        let sql = format!(
            "SELECT {SESSION_COLUMNS} FROM race_sessions
             WHERE workspace_root = ?1
             ORDER BY created_at_ms DESC, id DESC
             LIMIT ?2"
        );
        let mut stmt = tx.prepare(&sql)?;
        let mut rows = stmt.query(params![workspace_root, MAX_LIST_RACES_LIMIT])?;
        let mut races = Vec::new();
        while let Some(row) = rows.next()? {
            races.push(race_session_from_row(row)?);
        }
        drop(rows);
        drop(stmt);
        hydrate_racers_for_races(&tx, &mut races)?;
        Ok(races)
    }

    pub fn list_races(&self) -> Result<Vec<RaceSnapshot>> {
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        let sql = format!(
            "SELECT {SESSION_COLUMNS} FROM race_sessions
             ORDER BY created_at_ms DESC, id DESC
             LIMIT ?1"
        );
        let mut stmt = tx.prepare(&sql)?;
        let mut rows = stmt.query(params![MAX_LIST_RACES_LIMIT])?;
        let mut races = Vec::new();
        while let Some(row) = rows.next()? {
            races.push(race_session_from_row(row)?);
        }
        drop(rows);
        drop(stmt);
        hydrate_racers_for_races(&tx, &mut races)?;
        Ok(races)
    }

    pub fn find_race_by_racer_thread(&self, thread_id: &ThreadId) -> Result<Option<RaceSnapshot>> {
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        let mut stmt = tx.prepare("SELECT race_id FROM race_racers WHERE thread_id = ?1")?;
        let mut rows = stmt.query(params![thread_id.to_string()])?;
        let Some(row) = rows.next()? else {
            return Ok(None);
        };
        let race_id_str: String = row.get(0)?;
        let race_id = RaceId(parse_uuid(0, &race_id_str)?);
        drop(rows);
        drop(stmt);
        load_race_by_id(&tx, &race_id)
    }

    pub fn delete_race(&self, race_id: &RaceId) -> Result<bool> {
        let conn = self.lock()?;
        let affected = conn.execute(
            "DELETE FROM race_sessions WHERE id = ?1",
            params![race_id.to_string()],
        )?;
        Ok(affected > 0)
    }

    pub fn reconcile_running_races(&self, now_ms: i64) -> Result<usize> {
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "UPDATE race_racers
             SET status = 'cancelled',
                 live_phase_json = NULL,
                 ended_at_ms = COALESCE(ended_at_ms, ?1),
                 error = COALESCE(error, 'Interrupted by process restart')
             WHERE status IN ('pending', 'running', 'waiting_permission')",
            params![now_ms],
        )?;
        let reconciled = tx.execute(
            "UPDATE race_sessions
             SET status = 'cancelled',
                 resolved_at_ms = COALESCE(resolved_at_ms, ?1)
             WHERE status = 'running'",
            params![now_ms],
        )?;
        tx.commit()?;
        Ok(reconciled)
    }
}
