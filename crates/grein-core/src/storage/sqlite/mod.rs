mod migrate;
mod nodes;
mod profile_root_migrate;
mod races;
mod review_items;
mod snapshots;
mod spans;
#[cfg(test)]
mod tests_perf;
#[cfg(test)]
mod tests_races;
#[cfg(test)]
mod tests_remote_threads;
#[cfg(test)]
mod tests_review_items;
#[cfg(test)]
mod tests_snapshots;
#[cfg(test)]
mod tests_threads;
mod threads;

use std::collections::HashSet;
use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use rusqlite::{params, Connection, TransactionBehavior};
use uuid::Uuid;

use crate::blackboard::BlackboardEntry;
use crate::dag::DagStorage;
use crate::error::{CoreError, Result};
pub use crate::model::NodeHeader;
use crate::model::{
    Anchor, AnchorId, ConversationNode, NodeId, RaceId, ReviewItemId, SnapshotId, Thread, ThreadId,
    ThreadKind, ThreadStatus,
};
use crate::port::dto::{ExecutionSpan, RaceSnapshot, WorkspaceSnapshot};
use crate::port::outbound::SessionRepository;
use crate::review_inbox::{
    ResolveReviewItemInput, ReviewInboxFilter, ReviewItem, UpdateReviewItemInput,
    UpsertReviewItemInput,
};

pub struct SqliteStorage {
    conn: Mutex<Connection>,
    initialized: bool,
}

pub type SqliteDagStorage = SqliteStorage;

pub(super) fn conversion_error<E: std::error::Error + Send + Sync + 'static>(
    idx: usize,
    e: E,
) -> CoreError {
    CoreError::from(rusqlite::Error::FromSqlConversionFailure(
        idx,
        rusqlite::types::Type::Text,
        Box::new(e),
    ))
}

pub(super) fn parse_uuid(idx: usize, s: &str) -> Result<Uuid> {
    Uuid::parse_str(s).map_err(|e| conversion_error(idx, e))
}

pub(super) fn ensure_node_exists(conn: &Connection, node_id: &Uuid) -> Result<()> {
    let exists: i64 = conn.query_row(
        "SELECT count(*) FROM nodes WHERE id = ?1",
        params![node_id.to_string()],
        |row| row.get(0),
    )?;
    if exists == 0 {
        return Err(CoreError::NodeNotFound(node_id.to_string()));
    }
    Ok(())
}

impl SqliteStorage {
    pub fn new(mut conn: Connection) -> Result<Self> {
        // Pragmas must be applied outside of a transaction and before migrations.
        conn.execute_batch(
            "PRAGMA busy_timeout = 5000;
             PRAGMA foreign_keys = ON;
             PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;",
        )?;
        Self::apply_migrations(&mut conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
            initialized: true,
        })
    }

    pub fn open<P: AsRef<Path>>(path: P) -> Result<Self> {
        let conn = Connection::open(path)?;
        Self::new(conn)
    }

    pub fn open_read_only<P: AsRef<Path>>(path: P) -> Result<Self> {
        let flags =
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let conn = Connection::open_with_flags(path, flags)?;
        conn.execute_batch(
            "PRAGMA busy_timeout = 5000;
             PRAGMA query_only = ON;",
        )?;
        Ok(Self {
            conn: Mutex::new(conn),
            initialized: true,
        })
    }

    pub fn in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        Self::new(conn)
    }

    pub fn open_in_memory() -> Result<Self> {
        Self::in_memory()
    }

    pub fn is_initialized(&self) -> bool {
        self.initialized
    }

    pub(super) fn lock(&self) -> Result<MutexGuard<'_, Connection>> {
        self.conn
            .lock()
            .map_err(|_| CoreError::SyncError("sqlite connection mutex poisoned".to_string()))
    }

    pub fn run_migrations(&self) -> Result<()> {
        let mut conn = self.lock()?;
        Self::apply_migrations(&mut conn)
    }

    fn apply_migrations(conn: &mut Connection) -> Result<()> {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS nodes (
                id TEXT PRIMARY KEY NOT NULL,
                parent_id TEXT,
                role TEXT NOT NULL,
                content TEXT NOT NULL,
                created_at INTEGER NOT NULL,
                FOREIGN KEY (parent_id) REFERENCES nodes(id) ON DELETE RESTRICT
            );
            CREATE INDEX IF NOT EXISTS idx_nodes_parent_id ON nodes(parent_id);
            CREATE INDEX IF NOT EXISTS idx_nodes_role ON nodes(role);
            CREATE INDEX IF NOT EXISTS idx_nodes_created_at ON nodes(created_at);

            CREATE TABLE IF NOT EXISTS threads (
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
                workspace_root TEXT,
                profile_id TEXT,
                remote_target_json TEXT,
                FOREIGN KEY (parent_node_id) REFERENCES nodes(id) ON DELETE RESTRICT,
                FOREIGN KEY (active_leaf_id) REFERENCES nodes(id) ON DELETE RESTRICT
            );
            CREATE INDEX IF NOT EXISTS idx_threads_parent_node ON threads(parent_node_id);
            CREATE INDEX IF NOT EXISTS idx_threads_created_at ON threads(created_at);
            CREATE INDEX IF NOT EXISTS idx_threads_active_leaf ON threads(active_leaf_id);

            CREATE TABLE IF NOT EXISTS migrated_workspaces (
                legacy_key TEXT PRIMARY KEY,
                source_path TEXT NOT NULL,
                migrated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS anchors (
                id TEXT PRIMARY KEY NOT NULL,
                level INTEGER NOT NULL,
                title TEXT NOT NULL,
                slug TEXT NOT NULL,
                line_number INTEGER NOT NULL,
                created_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS node_anchors (
                node_id TEXT NOT NULL,
                anchor_id TEXT NOT NULL,
                PRIMARY KEY (node_id, anchor_id),
                FOREIGN KEY (node_id) REFERENCES nodes(id) ON DELETE CASCADE,
                FOREIGN KEY (anchor_id) REFERENCES anchors(id) ON DELETE CASCADE
            );
            CREATE INDEX IF NOT EXISTS idx_node_anchors_anchor ON node_anchors(anchor_id);

            CREATE TABLE IF NOT EXISTS blackboard_entries (
                id TEXT PRIMARY KEY NOT NULL,
                key TEXT NOT NULL,
                value TEXT NOT NULL,
                kind TEXT NOT NULL,
                created_at INTEGER NOT NULL
            );
            CREATE UNIQUE INDEX IF NOT EXISTS idx_blackboard_entries_key_unique ON blackboard_entries(key);
            CREATE INDEX IF NOT EXISTS idx_blackboard_entries_kind ON blackboard_entries(kind);

            CREATE TABLE IF NOT EXISTS execution_spans (
                thread_id TEXT NOT NULL,
                span_id TEXT NOT NULL,
                trace_id TEXT NOT NULL,
                parent_span_id TEXT,
                schema_version TEXT NOT NULL,
                kind TEXT NOT NULL,
                name TEXT NOT NULL,
                phase TEXT NOT NULL,
                started_at_ms INTEGER NOT NULL,
                ended_at_ms INTEGER,
                input_tokens INTEGER,
                output_tokens INTEGER,
                summary TEXT,
                detail TEXT,
                file_paths_json TEXT,
                exit_code INTEGER,
                error TEXT,
                PRIMARY KEY (thread_id, span_id),
                FOREIGN KEY (thread_id) REFERENCES threads(id) ON DELETE CASCADE
            );
            CREATE INDEX IF NOT EXISTS idx_execution_spans_thread_start ON execution_spans(thread_id, started_at_ms, span_id);
            CREATE INDEX IF NOT EXISTS idx_execution_spans_thread_trace_start ON execution_spans(thread_id, trace_id, started_at_ms);
            CREATE INDEX IF NOT EXISTS idx_execution_spans_thread_parent ON execution_spans(thread_id, parent_span_id);

            CREATE TABLE IF NOT EXISTS race_sessions (
                id TEXT PRIMARY KEY NOT NULL,
                parent_thread_id TEXT NOT NULL,
                fork_node_id TEXT NOT NULL,
                prompt TEXT NOT NULL,
                workspace_root TEXT NOT NULL,
                base_cwd TEXT NOT NULL,
                base_ref TEXT,
                base_branch TEXT,
                base_dirty INTEGER NOT NULL DEFAULT 0,
                status TEXT NOT NULL,
                winner_thread_id TEXT,
                resolution_mode TEXT,
                created_at_ms INTEGER NOT NULL,
                resolved_at_ms INTEGER,
                FOREIGN KEY (parent_thread_id) REFERENCES threads(id) ON DELETE CASCADE,
                FOREIGN KEY (fork_node_id) REFERENCES nodes(id) ON DELETE RESTRICT,
                FOREIGN KEY (winner_thread_id) REFERENCES threads(id) ON DELETE SET NULL
            );
            CREATE INDEX IF NOT EXISTS idx_race_sessions_workspace_created ON race_sessions(workspace_root, created_at_ms DESC, id DESC);
            CREATE INDEX IF NOT EXISTS idx_race_sessions_parent_thread ON race_sessions(parent_thread_id);
            CREATE INDEX IF NOT EXISTS idx_race_sessions_winner_thread ON race_sessions(winner_thread_id);
            CREATE INDEX IF NOT EXISTS idx_race_sessions_fork_node ON race_sessions(fork_node_id);

            CREATE TABLE IF NOT EXISTS race_racers (
                race_id TEXT NOT NULL,
                slot INTEGER NOT NULL CHECK (slot >= 0 AND slot < 3),
                thread_id TEXT NOT NULL UNIQUE,
                provider_id TEXT,
                model_override TEXT,
                effort_override TEXT,
                label TEXT,
                worktree_path TEXT,
                branch_name TEXT,
                status TEXT NOT NULL,
                live_phase_json TEXT,
                started_at_ms INTEGER,
                ended_at_ms INTEGER,
                elapsed_ms INTEGER,
                files_changed INTEGER NOT NULL DEFAULT 0,
                insertions INTEGER NOT NULL DEFAULT 0,
                deletions INTEGER NOT NULL DEFAULT 0,
                input_tokens INTEGER NOT NULL DEFAULT 0,
                output_tokens INTEGER NOT NULL DEFAULT 0,
                preflight_json TEXT,
                error TEXT,
                PRIMARY KEY (race_id, slot),
                FOREIGN KEY (race_id) REFERENCES race_sessions(id) ON DELETE CASCADE,
                FOREIGN KEY (thread_id) REFERENCES threads(id) ON DELETE CASCADE
            );
            CREATE INDEX IF NOT EXISTS idx_race_racers_thread ON race_racers(thread_id);

            CREATE TABLE IF NOT EXISTS workspace_snapshots (
                id TEXT PRIMARY KEY NOT NULL,
                thread_id TEXT NOT NULL,
                node_id TEXT,
                turn_id TEXT,
                tool_call_id TEXT,
                tool_name TEXT,
                trigger TEXT NOT NULL,
                label TEXT,
                workspace_root TEXT NOT NULL,
                worktree_path TEXT NOT NULL,
                backend TEXT NOT NULL,
                git_ref TEXT,
                commit_oid TEXT,
                tree_oid TEXT,
                base_head_oid TEXT,
                base_branch TEXT,
                shadow_path TEXT,
                files_changed INTEGER NOT NULL DEFAULT 0,
                insertions INTEGER NOT NULL DEFAULT 0,
                deletions INTEGER NOT NULL DEFAULT 0,
                pinned INTEGER NOT NULL DEFAULT 0,
                created_at_ms INTEGER NOT NULL,
                FOREIGN KEY (thread_id) REFERENCES threads(id) ON DELETE CASCADE,
                FOREIGN KEY (node_id) REFERENCES nodes(id) ON DELETE SET NULL
            );
            CREATE INDEX IF NOT EXISTS idx_workspace_snapshots_thread_created ON workspace_snapshots(thread_id, created_at_ms DESC, id DESC);
            CREATE INDEX IF NOT EXISTS idx_workspace_snapshots_workspace_created ON workspace_snapshots(workspace_root, created_at_ms DESC, id DESC);
            CREATE INDEX IF NOT EXISTS idx_workspace_snapshots_node ON workspace_snapshots(node_id);

            CREATE TABLE IF NOT EXISTS review_items (
                id TEXT PRIMARY KEY NOT NULL,
                kind TEXT NOT NULL,
                status TEXT NOT NULL,
                priority TEXT NOT NULL,
                title TEXT NOT NULL,
                summary TEXT NOT NULL,
                target TEXT,
                dedupe_key TEXT,
                workspace_root TEXT,
                thread_id TEXT,
                source_agent TEXT,
                resolution_note TEXT,
                created_at_ms INTEGER NOT NULL,
                updated_at_ms INTEGER NOT NULL,
                resolved_at_ms INTEGER,
                FOREIGN KEY (thread_id) REFERENCES threads(id) ON DELETE SET NULL
            );
            CREATE UNIQUE INDEX IF NOT EXISTS idx_review_items_dedupe_scope
                ON review_items(COALESCE(workspace_root, ''), dedupe_key)
                WHERE dedupe_key IS NOT NULL;
            CREATE INDEX IF NOT EXISTS idx_review_items_status_updated
                ON review_items(status, updated_at_ms DESC, id DESC);
            CREATE INDEX IF NOT EXISTS idx_review_items_workspace_status_updated
                ON review_items(workspace_root, status, updated_at_ms DESC, id DESC);
            CREATE INDEX IF NOT EXISTS idx_review_items_thread
                ON review_items(thread_id);",
        )?;

        let existing_columns = {
            let mut stmt = tx.prepare("PRAGMA table_info(threads)")?;
            let rows = stmt.query_map([], |row| row.get::<_, String>(1))?;
            let mut columns = HashSet::new();
            for col in rows {
                columns.insert(col?);
            }
            columns
        };

        let thread_column_migrations = [
            (
                "title",
                "ALTER TABLE threads ADD COLUMN title TEXT NOT NULL DEFAULT ''",
            ),
            (
                "acp_session_id",
                "ALTER TABLE threads ADD COLUMN acp_session_id TEXT",
            ),
            (
                "merged",
                "ALTER TABLE threads ADD COLUMN merged INTEGER NOT NULL DEFAULT 0",
            ),
            (
                "parent_thread_id",
                "ALTER TABLE threads ADD COLUMN parent_thread_id TEXT",
            ),
            (
                "kind",
                "ALTER TABLE threads ADD COLUMN kind TEXT NOT NULL DEFAULT 'agent'",
            ),
            ("cwd", "ALTER TABLE threads ADD COLUMN cwd TEXT"),
            (
                "custom_name",
                "ALTER TABLE threads ADD COLUMN custom_name TEXT",
            ),
            (
                "agent_provider",
                "ALTER TABLE threads ADD COLUMN agent_provider TEXT",
            ),
            (
                "workspace_root",
                "ALTER TABLE threads ADD COLUMN workspace_root TEXT",
            ),
            (
                "profile_id",
                "ALTER TABLE threads ADD COLUMN profile_id TEXT",
            ),
            (
                "remote_target_json",
                "ALTER TABLE threads ADD COLUMN remote_target_json TEXT",
            ),
        ];
        for (column_name, ddl) in thread_column_migrations {
            if !existing_columns.contains(column_name) {
                tx.execute(ddl, [])?;
            }
        }
        tx.execute(
            "CREATE INDEX IF NOT EXISTS idx_threads_parent_thread ON threads(parent_thread_id)",
            [],
        )?;

        tx.commit()?;
        Ok(())
    }

    pub fn table_exists(&self, table_name: &str) -> Result<bool> {
        let conn = self.lock()?;
        let count: i64 = conn.query_row(
            "SELECT count(*) FROM sqlite_master WHERE type='table' AND name=?1",
            params![table_name],
            |row| row.get(0),
        )?;
        Ok(count > 0)
    }

    pub fn list_tables(&self) -> Result<Vec<String>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare("SELECT name FROM sqlite_master WHERE type='table'")?;
        let rows = stmt.query_map([], |row| row.get(0))?;
        let mut tables = Vec::new();
        for r in rows {
            tables.push(r?);
        }
        Ok(tables)
    }
}

impl SessionRepository for SqliteStorage {
    fn insert_anchor(&self, anchor_id: &Uuid, anchor: &Anchor) -> Result<()> {
        SqliteStorage::insert_anchor(self, anchor_id, anchor)
    }

    fn list_anchors(&self) -> Result<Vec<(AnchorId, Anchor)>> {
        SqliteStorage::list_anchors(self)
    }

    fn link_node_anchor(&self, node_id: &Uuid, anchor_id: &Uuid) -> Result<()> {
        SqliteStorage::link_node_anchor(self, node_id, anchor_id)
    }

    fn list_anchors_for_node(&self, node_id: &Uuid) -> Result<Vec<Anchor>> {
        SqliteStorage::list_anchors_for_node(self, node_id)
    }

    fn list_root_nodes(&self) -> Result<Vec<ConversationNode>> {
        SqliteStorage::list_root_nodes(self)
    }

    fn list_node_headers(&self) -> Result<Vec<NodeHeader>> {
        SqliteStorage::list_node_headers(self)
    }

    fn list_recent_user_prompts(&self, limit: usize) -> Result<Vec<String>> {
        SqliteStorage::list_recent_user_prompts(self, limit)
    }

    fn insert_thread(&self, thread: &Thread) -> Result<()> {
        SqliteStorage::insert_thread(self, thread)
    }

    fn create_thread_with_kind(
        &self,
        parent_node_id: NodeId,
        anchor_id: AnchorId,
        title: Option<&str>,
        parent_thread_id: Option<ThreadId>,
        kind: ThreadKind,
        cwd: Option<&str>,
    ) -> Result<ThreadId> {
        SqliteStorage::create_thread_with_kind(
            self,
            parent_node_id,
            anchor_id,
            title,
            parent_thread_id,
            kind,
            cwd,
        )
    }

    fn create_thread_with_parent(
        &self,
        parent_node_id: NodeId,
        anchor_id: AnchorId,
        title: Option<&str>,
        parent_thread_id: Option<ThreadId>,
    ) -> Result<ThreadId> {
        SqliteStorage::create_thread_with_parent(
            self,
            parent_node_id,
            anchor_id,
            title,
            parent_thread_id,
        )
    }

    fn create_thread_with_title(
        &self,
        parent_node_id: NodeId,
        anchor_id: AnchorId,
        title: &str,
    ) -> Result<ThreadId> {
        SqliteStorage::create_thread_with_title(self, parent_node_id, anchor_id, title)
    }

    fn reparent_child_threads(
        &self,
        old_parent_id: &ThreadId,
        new_parent_id: Option<&ThreadId>,
    ) -> Result<usize> {
        SqliteStorage::reparent_child_threads(self, old_parent_id, new_parent_id)
    }

    fn update_thread_title(&self, thread_id: &ThreadId, title: &str) -> Result<()> {
        SqliteStorage::update_thread_title(self, thread_id, title)
    }

    fn update_thread_acp_session_id(
        &self,
        thread_id: &ThreadId,
        session_id: Option<&str>,
    ) -> Result<()> {
        SqliteStorage::update_thread_acp_session_id(self, thread_id, session_id)
    }

    fn mark_thread_merged(&self, thread_id: &ThreadId, merged: bool) -> Result<()> {
        SqliteStorage::mark_thread_merged(self, thread_id, merged)
    }

    fn update_thread_cwd(&self, thread_id: &ThreadId, cwd: Option<&str>) -> Result<()> {
        SqliteStorage::update_thread_cwd(self, thread_id, cwd)
    }

    fn update_thread_custom_name(
        &self,
        thread_id: &ThreadId,
        custom_name: Option<&str>,
    ) -> Result<()> {
        SqliteStorage::update_thread_custom_name(self, thread_id, custom_name)
    }

    fn update_thread_agent_provider(
        &self,
        thread_id: &ThreadId,
        provider: Option<&str>,
    ) -> Result<()> {
        SqliteStorage::update_thread_agent_provider(self, thread_id, provider)
    }

    fn set_thread_workspace_root(
        &self,
        thread_id: ThreadId,
        workspace_root: Option<&str>,
    ) -> Result<()> {
        SqliteStorage::set_thread_workspace_root(self, thread_id, workspace_root)
    }

    fn update_thread_profile_id(
        &self,
        thread_id: &ThreadId,
        profile_id: Option<&str>,
    ) -> Result<()> {
        SqliteStorage::update_thread_profile_id(self, thread_id, profile_id)
    }

    fn delete_thread(&self, thread_id: &ThreadId) -> Result<bool> {
        SqliteStorage::delete_thread(self, *thread_id)
    }

    fn replace_thread_root(
        &self,
        old_thread_id: &ThreadId,
        new_root: &ConversationNode,
        replacement_thread: &Thread,
    ) -> Result<()> {
        SqliteStorage::replace_thread_root(self, old_thread_id, new_root, replacement_thread)
    }

    fn get_thread_leaf(&self, thread_id: &ThreadId) -> Result<NodeId> {
        SqliteStorage::get_thread_leaf(self, *thread_id)
    }

    fn get_thread_state(&self, thread_id: &ThreadId) -> Result<ThreadStatus> {
        SqliteStorage::get_thread_state(self, *thread_id)
    }

    fn reset_inflight_thread_statuses(&self) -> Result<usize> {
        SqliteStorage::reset_inflight_thread_statuses(self)
    }

    fn insert_blackboard_entry(&self, entry: &BlackboardEntry) -> Result<()> {
        SqliteStorage::insert_blackboard_entry(self, entry)
    }

    fn get_blackboard_entry(&self, key: &str) -> Result<Option<BlackboardEntry>> {
        SqliteStorage::get_blackboard_entry(self, key)
    }

    fn list_blackboard_entries(&self) -> Result<Vec<BlackboardEntry>> {
        SqliteStorage::list_blackboard_entries(self)
    }

    fn delete_blackboard_entry(&self, key: &str) -> Result<bool> {
        SqliteStorage::delete_blackboard_entry(self, key)
    }

    fn migrate_legacy_workspace_for_cwd(&self, anchor: &Path) -> Result<usize> {
        SqliteStorage::migrate_legacy_workspace_for_cwd(self, anchor)
    }

    fn migrate_legacy_root_threads_to_profile_roots(
        &self,
        default_profile_id: &str,
    ) -> Result<usize> {
        SqliteStorage::migrate_legacy_root_threads_to_profile_roots(self, default_profile_id)
    }

    fn upsert_execution_span(&self, span: &ExecutionSpan) -> Result<()> {
        SqliteStorage::upsert_execution_span(self, span)
    }

    fn list_execution_spans(
        &self,
        thread_id: &str,
        max_turns: usize,
    ) -> Result<Vec<ExecutionSpan>> {
        SqliteStorage::list_execution_spans(self, thread_id, max_turns)
    }

    fn prune_execution_spans(
        &self,
        thread_id: &str,
        max_turns: usize,
        max_spans: usize,
    ) -> Result<usize> {
        SqliteStorage::prune_execution_spans(self, thread_id, max_turns, max_spans)
    }

    fn delete_execution_spans_by_parent(
        &self,
        thread_id: &str,
        parent_span_id: &str,
    ) -> Result<usize> {
        SqliteStorage::delete_execution_spans_by_parent(self, thread_id, parent_span_id)
    }

    fn upsert_race(&self, race: &RaceSnapshot) -> Result<()> {
        SqliteStorage::upsert_race(self, race)
    }

    fn get_race(&self, race_id: &RaceId) -> Result<Option<RaceSnapshot>> {
        SqliteStorage::get_race(self, race_id)
    }

    fn list_races_for_workspace(&self, workspace_root: &str) -> Result<Vec<RaceSnapshot>> {
        SqliteStorage::list_races_for_workspace(self, workspace_root)
    }

    fn list_races(&self) -> Result<Vec<RaceSnapshot>> {
        SqliteStorage::list_races(self)
    }

    fn find_race_by_racer_thread(&self, thread_id: &ThreadId) -> Result<Option<RaceSnapshot>> {
        SqliteStorage::find_race_by_racer_thread(self, thread_id)
    }

    fn delete_race(&self, race_id: &RaceId) -> Result<bool> {
        SqliteStorage::delete_race(self, race_id)
    }

    fn reconcile_running_races(&self, now_ms: i64) -> Result<usize> {
        SqliteStorage::reconcile_running_races(self, now_ms)
    }

    fn insert_snapshot(&self, snapshot: &WorkspaceSnapshot) -> Result<()> {
        SqliteStorage::insert_snapshot(self, snapshot)
    }

    fn get_snapshot(&self, snapshot_id: &SnapshotId) -> Result<Option<WorkspaceSnapshot>> {
        SqliteStorage::get_snapshot(self, snapshot_id)
    }

    fn list_snapshots_for_thread(&self, thread_id: &ThreadId) -> Result<Vec<WorkspaceSnapshot>> {
        SqliteStorage::list_snapshots_for_thread(self, thread_id)
    }

    fn list_snapshots_for_workspace(&self, workspace_root: &str) -> Result<Vec<WorkspaceSnapshot>> {
        SqliteStorage::list_snapshots_for_workspace(self, workspace_root)
    }

    fn latest_snapshot_for_thread(
        &self,
        thread_id: &ThreadId,
    ) -> Result<Option<WorkspaceSnapshot>> {
        SqliteStorage::latest_snapshot_for_thread(self, thread_id)
    }

    fn set_snapshot_pinned(&self, snapshot_id: &SnapshotId, pinned: bool) -> Result<bool> {
        SqliteStorage::set_snapshot_pinned(self, snapshot_id, pinned)
    }

    fn delete_snapshot(&self, snapshot_id: &SnapshotId) -> Result<bool> {
        SqliteStorage::delete_snapshot(self, snapshot_id)
    }

    fn prune_snapshots_for_thread(
        &self,
        thread_id: &ThreadId,
        max_snapshots: usize,
    ) -> Result<Vec<WorkspaceSnapshot>> {
        SqliteStorage::prune_snapshots_for_thread(self, thread_id, max_snapshots)
    }

    fn upsert_review_item(&self, input: &UpsertReviewItemInput) -> Result<ReviewItem> {
        SqliteStorage::upsert_review_item(self, input)
    }

    fn get_review_item(&self, id: &ReviewItemId) -> Result<Option<ReviewItem>> {
        SqliteStorage::get_review_item(self, id)
    }

    fn update_review_item(&self, input: &UpdateReviewItemInput) -> Result<ReviewItem> {
        SqliteStorage::update_review_item(self, input)
    }

    fn resolve_review_item(&self, input: &ResolveReviewItemInput) -> Result<ReviewItem> {
        SqliteStorage::resolve_review_item(self, input)
    }

    fn list_review_items(&self, filter: &ReviewInboxFilter) -> Result<Vec<ReviewItem>> {
        SqliteStorage::list_review_items(self, filter)
    }
}

impl DagStorage for SqliteStorage {
    fn insert_node(&self, node: &ConversationNode) -> Result<()> {
        SqliteStorage::insert_node(self, node)
    }

    fn get_node(&self, id: &Uuid) -> Result<Option<ConversationNode>> {
        SqliteStorage::get_node(self, id)
    }

    fn get_children(&self, parent_id: &Uuid) -> Result<Vec<ConversationNode>> {
        SqliteStorage::get_children(self, parent_id)
    }

    fn get_trunk_path(&self, leaf_id: &Uuid) -> Result<Vec<ConversationNode>> {
        SqliteStorage::get_trunk_path(self, leaf_id)
    }

    fn create_thread(&self, parent_node_id: &Uuid, anchor_id: &Uuid) -> Result<Uuid> {
        SqliteStorage::create_thread(self, parent_node_id, anchor_id).map(|id| id.0)
    }

    fn get_thread(&self, thread_id: &Uuid) -> Result<Option<Thread>> {
        SqliteStorage::get_thread(self, thread_id)
    }

    fn list_threads(&self) -> Result<Vec<Thread>> {
        SqliteStorage::list_threads(self)
    }

    fn list_nodes(&self) -> Result<Vec<ConversationNode>> {
        SqliteStorage::list_nodes(self)
    }

    fn get_anchor(&self, anchor_id: &Uuid) -> Result<Option<Anchor>> {
        SqliteStorage::get_anchor(self, anchor_id)
    }

    fn update_thread_leaf(&self, thread_id: &Uuid, leaf_id: &Uuid) -> Result<()> {
        SqliteStorage::update_thread_leaf(self, thread_id, leaf_id)
    }

    fn update_thread_status(&self, thread_id: &Uuid, status: ThreadStatus) -> Result<()> {
        SqliteStorage::update_thread_status(self, thread_id, status)
    }
}
