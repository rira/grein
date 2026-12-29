use std::path::Path;

use uuid::Uuid;

use crate::blackboard::BlackboardEntry;
use crate::dag::DagStorage;
use crate::error::Result;
use crate::model::{
    Anchor, AnchorId, ConversationNode, NodeHeader, NodeId, RaceId, ReviewItemId, SnapshotId,
    Thread, ThreadId, ThreadKind, ThreadStatus,
};
use crate::port::dto::{ExecutionSpan, RaceSnapshot, WorkspaceSnapshot};
use crate::review_inbox::{
    ResolveReviewItemInput, ReviewInboxFilter, ReviewItem, UpdateReviewItemInput,
    UpsertReviewItemInput,
};

/// Narrow outbound persistence port for conversation DAG nodes.
pub trait NodeRepository: Send + Sync {
    fn insert_node(&self, node: &ConversationNode) -> Result<()>;
    fn get_node(&self, id: &Uuid) -> Result<Option<ConversationNode>>;
    fn get_children(&self, parent_id: &Uuid) -> Result<Vec<ConversationNode>>;
    fn get_trunk_path(&self, leaf_id: &Uuid) -> Result<Vec<ConversationNode>>;
    fn list_nodes(&self) -> Result<Vec<ConversationNode>>;
    fn list_root_nodes(&self) -> Result<Vec<ConversationNode>>;
    fn list_recent_user_prompts(&self, limit: usize) -> Result<Vec<String>>;
}

/// Narrow outbound persistence port for document/code anchors and node-anchor links.
pub trait AnchorRepository: Send + Sync {
    fn insert_anchor(&self, anchor_id: &Uuid, anchor: &Anchor) -> Result<()>;
    fn get_anchor(&self, anchor_id: &Uuid) -> Result<Option<Anchor>>;
    fn list_anchors(&self) -> Result<Vec<(AnchorId, Anchor)>>;
    fn link_node_anchor(&self, node_id: &Uuid, anchor_id: &Uuid) -> Result<()>;
    fn list_anchors_for_node(&self, node_id: &Uuid) -> Result<Vec<Anchor>>;
}

/// Narrow outbound persistence port for thread lifecycle and metadata.
pub trait ThreadRepository: Send + Sync {
    fn create_thread(&self, parent_node_id: &Uuid, anchor_id: &Uuid) -> Result<Uuid>;
    fn get_thread(&self, thread_id: &Uuid) -> Result<Option<Thread>>;
    fn list_threads(&self) -> Result<Vec<Thread>>;
    fn update_thread_leaf(&self, thread_id: &Uuid, leaf_id: &Uuid) -> Result<()>;
    fn update_thread_status(&self, thread_id: &Uuid, status: ThreadStatus) -> Result<()>;
    fn insert_thread(&self, thread: &Thread) -> Result<()>;
    fn create_thread_with_kind(
        &self,
        parent_node_id: NodeId,
        anchor_id: AnchorId,
        title: Option<&str>,
        parent_thread_id: Option<ThreadId>,
        kind: ThreadKind,
        cwd: Option<&str>,
    ) -> Result<ThreadId>;
    fn create_thread_with_parent(
        &self,
        parent_node_id: NodeId,
        anchor_id: AnchorId,
        title: Option<&str>,
        parent_thread_id: Option<ThreadId>,
    ) -> Result<ThreadId>;
    fn create_thread_with_title(
        &self,
        parent_node_id: NodeId,
        anchor_id: AnchorId,
        title: &str,
    ) -> Result<ThreadId>;
    fn reparent_child_threads(
        &self,
        old_parent_id: &ThreadId,
        new_parent_id: Option<&ThreadId>,
    ) -> Result<usize>;
    fn update_thread_title(&self, thread_id: &ThreadId, title: &str) -> Result<()>;
    fn update_thread_acp_session_id(
        &self,
        thread_id: &ThreadId,
        session_id: Option<&str>,
    ) -> Result<()>;
    fn mark_thread_merged(&self, thread_id: &ThreadId, merged: bool) -> Result<()>;
    fn update_thread_cwd(&self, thread_id: &ThreadId, cwd: Option<&str>) -> Result<()>;
    fn update_thread_custom_name(
        &self,
        thread_id: &ThreadId,
        custom_name: Option<&str>,
    ) -> Result<()>;
    fn update_thread_agent_provider(
        &self,
        thread_id: &ThreadId,
        provider: Option<&str>,
    ) -> Result<()>;
    fn update_thread_profile_id(
        &self,
        thread_id: &ThreadId,
        profile_id: Option<&str>,
    ) -> Result<()>;
    fn set_thread_workspace_root(
        &self,
        thread_id: ThreadId,
        workspace_root: Option<&str>,
    ) -> Result<()>;
    fn delete_thread(&self, thread_id: &ThreadId) -> Result<bool>;
    fn replace_thread_root(
        &self,
        old_thread_id: &ThreadId,
        new_root: &ConversationNode,
        replacement_thread: &Thread,
    ) -> Result<()>;
    fn get_thread_leaf(&self, thread_id: &ThreadId) -> Result<NodeId>;
    fn get_thread_state(&self, thread_id: &ThreadId) -> Result<ThreadStatus>;
    fn reset_inflight_thread_statuses(&self) -> Result<usize>;
}

/// Narrow outbound persistence port for blackboard scratchpad entries.
pub trait BlackboardRepository: Send + Sync {
    fn insert_blackboard_entry(&self, entry: &BlackboardEntry) -> Result<()>;
    fn get_blackboard_entry(&self, key: &str) -> Result<Option<BlackboardEntry>>;
    fn list_blackboard_entries(&self) -> Result<Vec<BlackboardEntry>>;
    fn delete_blackboard_entry(&self, key: &str) -> Result<bool>;
}

/// Narrow outbound port for migrating legacy workspace and root thread state.
pub trait LegacyMigrationPort: Send + Sync {
    fn migrate_legacy_workspace_for_cwd(&self, anchor: &Path) -> Result<usize>;
    fn migrate_legacy_root_threads_to_profile_roots(
        &self,
        default_profile_id: &str,
    ) -> Result<usize>;
}

/// Narrow outbound persistence port for execution trace spans.
pub trait SpanRepository: Send + Sync {
    fn upsert_execution_span(&self, span: &ExecutionSpan) -> Result<()>;
    fn list_execution_spans(&self, thread_id: &str, max_turns: usize)
        -> Result<Vec<ExecutionSpan>>;
    fn prune_execution_spans(
        &self,
        thread_id: &str,
        max_turns: usize,
        max_spans: usize,
    ) -> Result<usize>;
    fn delete_execution_spans_by_parent(
        &self,
        thread_id: &str,
        parent_span_id: &str,
    ) -> Result<usize>;
}

/// Narrow outbound persistence port for multi-agent race sessions and racer state.
pub trait RaceRepository: Send + Sync {
    fn upsert_race(&self, race: &RaceSnapshot) -> Result<()>;
    fn get_race(&self, race_id: &RaceId) -> Result<Option<RaceSnapshot>>;
    fn list_races_for_workspace(&self, workspace_root: &str) -> Result<Vec<RaceSnapshot>>;
    fn list_races(&self) -> Result<Vec<RaceSnapshot>>;
    fn find_race_by_racer_thread(&self, thread_id: &ThreadId) -> Result<Option<RaceSnapshot>>;
    fn delete_race(&self, race_id: &RaceId) -> Result<bool>;
    fn reconcile_running_races(&self, now_ms: i64) -> Result<usize>;
}

/// Narrow outbound persistence port for workspace snapshots.
pub trait SnapshotRepository: Send + Sync {
    fn insert_snapshot(&self, snapshot: &WorkspaceSnapshot) -> Result<()>;
    fn get_snapshot(&self, snapshot_id: &SnapshotId) -> Result<Option<WorkspaceSnapshot>>;
    fn list_snapshots_for_thread(&self, thread_id: &ThreadId) -> Result<Vec<WorkspaceSnapshot>>;
    fn list_snapshots_for_workspace(&self, workspace_root: &str) -> Result<Vec<WorkspaceSnapshot>>;
    fn latest_snapshot_for_thread(&self, thread_id: &ThreadId)
        -> Result<Option<WorkspaceSnapshot>>;
    fn set_snapshot_pinned(&self, snapshot_id: &SnapshotId, pinned: bool) -> Result<bool>;
    fn delete_snapshot(&self, snapshot_id: &SnapshotId) -> Result<bool>;
    fn prune_snapshots_for_thread(
        &self,
        thread_id: &ThreadId,
        max_snapshots: usize,
    ) -> Result<Vec<WorkspaceSnapshot>>;
}

/// Narrow outbound persistence port for Control Tower review inbox items.
pub trait ReviewInboxRepository: Send + Sync {
    fn upsert_review_item(&self, input: &UpsertReviewItemInput) -> Result<ReviewItem>;
    fn get_review_item(&self, id: &ReviewItemId) -> Result<Option<ReviewItem>>;
    fn update_review_item(&self, input: &UpdateReviewItemInput) -> Result<ReviewItem>;
    fn resolve_review_item(&self, input: &ResolveReviewItemInput) -> Result<ReviewItem>;
    fn list_review_items(&self, filter: &ReviewInboxFilter) -> Result<Vec<ReviewItem>>;
}

/// Outbound persistence facade for session DAG nodes, threads, anchors, and blackboard state.
pub trait SessionRepository: DagStorage + Send + Sync {
    fn insert_anchor(&self, anchor_id: &Uuid, anchor: &Anchor) -> Result<()>;
    fn list_anchors(&self) -> Result<Vec<(AnchorId, Anchor)>>;
    fn link_node_anchor(&self, node_id: &Uuid, anchor_id: &Uuid) -> Result<()>;
    fn list_anchors_for_node(&self, node_id: &Uuid) -> Result<Vec<Anchor>>;

    fn list_root_nodes(&self) -> Result<Vec<ConversationNode>>;
    fn list_node_headers(&self) -> Result<Vec<NodeHeader>> {
        Ok(self
            .list_nodes()?
            .into_iter()
            .map(|n| NodeHeader {
                is_internal_root: n.parent_id.is_none()
                    && n.role == crate::model::AuthorRole::System
                    && (n.content.is_empty() || n.content == "Session initialized"),
                id: n.id,
                parent_id: n.parent_id,
                role: n.role,
                created_at: 0,
            })
            .collect())
    }
    fn list_recent_user_prompts(&self, limit: usize) -> Result<Vec<String>>;

    fn insert_thread(&self, thread: &Thread) -> Result<()>;
    fn create_thread_with_kind(
        &self,
        parent_node_id: NodeId,
        anchor_id: AnchorId,
        title: Option<&str>,
        parent_thread_id: Option<ThreadId>,
        kind: ThreadKind,
        cwd: Option<&str>,
    ) -> Result<ThreadId>;
    fn create_thread_with_parent(
        &self,
        parent_node_id: NodeId,
        anchor_id: AnchorId,
        title: Option<&str>,
        parent_thread_id: Option<ThreadId>,
    ) -> Result<ThreadId>;
    fn create_thread_with_title(
        &self,
        parent_node_id: NodeId,
        anchor_id: AnchorId,
        title: &str,
    ) -> Result<ThreadId>;
    fn reparent_child_threads(
        &self,
        old_parent_id: &ThreadId,
        new_parent_id: Option<&ThreadId>,
    ) -> Result<usize>;
    fn update_thread_title(&self, thread_id: &ThreadId, title: &str) -> Result<()>;
    fn update_thread_acp_session_id(
        &self,
        thread_id: &ThreadId,
        session_id: Option<&str>,
    ) -> Result<()>;
    fn mark_thread_merged(&self, thread_id: &ThreadId, merged: bool) -> Result<()>;
    fn update_thread_cwd(&self, thread_id: &ThreadId, cwd: Option<&str>) -> Result<()>;
    fn update_thread_custom_name(
        &self,
        thread_id: &ThreadId,
        custom_name: Option<&str>,
    ) -> Result<()>;
    fn update_thread_agent_provider(
        &self,
        thread_id: &ThreadId,
        provider: Option<&str>,
    ) -> Result<()>;
    fn update_thread_profile_id(
        &self,
        thread_id: &ThreadId,
        profile_id: Option<&str>,
    ) -> Result<()>;
    fn set_thread_workspace_root(
        &self,
        thread_id: ThreadId,
        workspace_root: Option<&str>,
    ) -> Result<()>;
    fn delete_thread(&self, thread_id: &ThreadId) -> Result<bool>;
    fn replace_thread_root(
        &self,
        old_thread_id: &ThreadId,
        new_root: &ConversationNode,
        replacement_thread: &Thread,
    ) -> Result<()>;
    fn get_thread_leaf(&self, thread_id: &ThreadId) -> Result<NodeId>;
    fn get_thread_state(&self, thread_id: &ThreadId) -> Result<ThreadStatus>;
    fn reset_inflight_thread_statuses(&self) -> Result<usize>;

    fn insert_blackboard_entry(&self, entry: &BlackboardEntry) -> Result<()>;
    fn get_blackboard_entry(&self, key: &str) -> Result<Option<BlackboardEntry>>;
    fn list_blackboard_entries(&self) -> Result<Vec<BlackboardEntry>>;
    fn delete_blackboard_entry(&self, key: &str) -> Result<bool>;

    fn migrate_legacy_workspace_for_cwd(&self, anchor: &Path) -> Result<usize>;

    fn migrate_legacy_root_threads_to_profile_roots(
        &self,
        default_profile_id: &str,
    ) -> Result<usize>;

    fn upsert_execution_span(&self, span: &ExecutionSpan) -> Result<()>;

    fn list_execution_spans(
        &self,
        _thread_id: &str,
        _max_turns: usize,
    ) -> Result<Vec<ExecutionSpan>> {
        Ok(Vec::new())
    }

    fn prune_execution_spans(
        &self,
        thread_id: &str,
        max_turns: usize,
        max_spans: usize,
    ) -> Result<usize>;

    fn delete_execution_spans_by_parent(
        &self,
        thread_id: &str,
        parent_span_id: &str,
    ) -> Result<usize>;

    fn upsert_race(&self, race: &RaceSnapshot) -> Result<()>;

    fn get_race(&self, _race_id: &RaceId) -> Result<Option<RaceSnapshot>> {
        Ok(None)
    }

    fn list_races_for_workspace(&self, _workspace_root: &str) -> Result<Vec<RaceSnapshot>> {
        Ok(Vec::new())
    }

    fn list_races(&self) -> Result<Vec<RaceSnapshot>> {
        Ok(Vec::new())
    }

    fn find_race_by_racer_thread(&self, _thread_id: &ThreadId) -> Result<Option<RaceSnapshot>> {
        Ok(None)
    }

    fn delete_race(&self, race_id: &RaceId) -> Result<bool>;

    fn reconcile_running_races(&self, now_ms: i64) -> Result<usize>;

    fn insert_snapshot(&self, snapshot: &WorkspaceSnapshot) -> Result<()>;

    fn get_snapshot(&self, _snapshot_id: &SnapshotId) -> Result<Option<WorkspaceSnapshot>> {
        Ok(None)
    }

    fn list_snapshots_for_thread(&self, _thread_id: &ThreadId) -> Result<Vec<WorkspaceSnapshot>> {
        Ok(Vec::new())
    }

    fn list_snapshots_for_workspace(
        &self,
        _workspace_root: &str,
    ) -> Result<Vec<WorkspaceSnapshot>> {
        Ok(Vec::new())
    }

    fn latest_snapshot_for_thread(
        &self,
        _thread_id: &ThreadId,
    ) -> Result<Option<WorkspaceSnapshot>> {
        Ok(None)
    }

    fn set_snapshot_pinned(&self, snapshot_id: &SnapshotId, pinned: bool) -> Result<bool>;

    fn delete_snapshot(&self, snapshot_id: &SnapshotId) -> Result<bool>;

    fn prune_snapshots_for_thread(
        &self,
        thread_id: &ThreadId,
        max_snapshots: usize,
    ) -> Result<Vec<WorkspaceSnapshot>>;

    fn upsert_review_item(&self, _input: &UpsertReviewItemInput) -> Result<ReviewItem> {
        Err(crate::error::CoreError::Storage(
            "review inbox not supported".to_string(),
        ))
    }

    fn get_review_item(&self, _id: &ReviewItemId) -> Result<Option<ReviewItem>> {
        Ok(None)
    }

    fn update_review_item(&self, _input: &UpdateReviewItemInput) -> Result<ReviewItem> {
        Err(crate::error::CoreError::Storage(
            "review inbox not supported".to_string(),
        ))
    }

    fn resolve_review_item(&self, _input: &ResolveReviewItemInput) -> Result<ReviewItem> {
        Err(crate::error::CoreError::Storage(
            "review inbox not supported".to_string(),
        ))
    }

    fn list_review_items(&self, _filter: &ReviewInboxFilter) -> Result<Vec<ReviewItem>> {
        Ok(Vec::new())
    }
}

impl<T: SessionRepository + ?Sized> NodeRepository for T {
    fn insert_node(&self, node: &ConversationNode) -> Result<()> {
        DagStorage::insert_node(self, node)
    }

    fn get_node(&self, id: &Uuid) -> Result<Option<ConversationNode>> {
        DagStorage::get_node(self, id)
    }

    fn get_children(&self, parent_id: &Uuid) -> Result<Vec<ConversationNode>> {
        DagStorage::get_children(self, parent_id)
    }

    fn get_trunk_path(&self, leaf_id: &Uuid) -> Result<Vec<ConversationNode>> {
        DagStorage::get_trunk_path(self, leaf_id)
    }

    fn list_nodes(&self) -> Result<Vec<ConversationNode>> {
        DagStorage::list_nodes(self)
    }

    fn list_root_nodes(&self) -> Result<Vec<ConversationNode>> {
        SessionRepository::list_root_nodes(self)
    }

    fn list_recent_user_prompts(&self, limit: usize) -> Result<Vec<String>> {
        SessionRepository::list_recent_user_prompts(self, limit)
    }
}

impl<T: SessionRepository + ?Sized> AnchorRepository for T {
    fn insert_anchor(&self, anchor_id: &Uuid, anchor: &Anchor) -> Result<()> {
        SessionRepository::insert_anchor(self, anchor_id, anchor)
    }

    fn get_anchor(&self, anchor_id: &Uuid) -> Result<Option<Anchor>> {
        DagStorage::get_anchor(self, anchor_id)
    }

    fn list_anchors(&self) -> Result<Vec<(AnchorId, Anchor)>> {
        SessionRepository::list_anchors(self)
    }

    fn link_node_anchor(&self, node_id: &Uuid, anchor_id: &Uuid) -> Result<()> {
        SessionRepository::link_node_anchor(self, node_id, anchor_id)
    }

    fn list_anchors_for_node(&self, node_id: &Uuid) -> Result<Vec<Anchor>> {
        SessionRepository::list_anchors_for_node(self, node_id)
    }
}

impl<T: SessionRepository + ?Sized> ThreadRepository for T {
    fn create_thread(&self, parent_node_id: &Uuid, anchor_id: &Uuid) -> Result<Uuid> {
        DagStorage::create_thread(self, parent_node_id, anchor_id)
    }

    fn get_thread(&self, thread_id: &Uuid) -> Result<Option<Thread>> {
        DagStorage::get_thread(self, thread_id)
    }

    fn list_threads(&self) -> Result<Vec<Thread>> {
        DagStorage::list_threads(self)
    }

    fn update_thread_leaf(&self, thread_id: &Uuid, leaf_id: &Uuid) -> Result<()> {
        DagStorage::update_thread_leaf(self, thread_id, leaf_id)
    }

    fn update_thread_status(&self, thread_id: &Uuid, status: ThreadStatus) -> Result<()> {
        DagStorage::update_thread_status(self, thread_id, status)
    }

    fn insert_thread(&self, thread: &Thread) -> Result<()> {
        SessionRepository::insert_thread(self, thread)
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
        SessionRepository::create_thread_with_kind(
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
        SessionRepository::create_thread_with_parent(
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
        SessionRepository::create_thread_with_title(self, parent_node_id, anchor_id, title)
    }

    fn reparent_child_threads(
        &self,
        old_parent_id: &ThreadId,
        new_parent_id: Option<&ThreadId>,
    ) -> Result<usize> {
        SessionRepository::reparent_child_threads(self, old_parent_id, new_parent_id)
    }

    fn update_thread_title(&self, thread_id: &ThreadId, title: &str) -> Result<()> {
        SessionRepository::update_thread_title(self, thread_id, title)
    }

    fn update_thread_acp_session_id(
        &self,
        thread_id: &ThreadId,
        session_id: Option<&str>,
    ) -> Result<()> {
        SessionRepository::update_thread_acp_session_id(self, thread_id, session_id)
    }

    fn mark_thread_merged(&self, thread_id: &ThreadId, merged: bool) -> Result<()> {
        SessionRepository::mark_thread_merged(self, thread_id, merged)
    }

    fn update_thread_cwd(&self, thread_id: &ThreadId, cwd: Option<&str>) -> Result<()> {
        SessionRepository::update_thread_cwd(self, thread_id, cwd)
    }

    fn update_thread_custom_name(
        &self,
        thread_id: &ThreadId,
        custom_name: Option<&str>,
    ) -> Result<()> {
        SessionRepository::update_thread_custom_name(self, thread_id, custom_name)
    }

    fn update_thread_agent_provider(
        &self,
        thread_id: &ThreadId,
        provider: Option<&str>,
    ) -> Result<()> {
        SessionRepository::update_thread_agent_provider(self, thread_id, provider)
    }

    fn update_thread_profile_id(
        &self,
        thread_id: &ThreadId,
        profile_id: Option<&str>,
    ) -> Result<()> {
        SessionRepository::update_thread_profile_id(self, thread_id, profile_id)
    }

    fn set_thread_workspace_root(
        &self,
        thread_id: ThreadId,
        workspace_root: Option<&str>,
    ) -> Result<()> {
        SessionRepository::set_thread_workspace_root(self, thread_id, workspace_root)
    }

    fn delete_thread(&self, thread_id: &ThreadId) -> Result<bool> {
        SessionRepository::delete_thread(self, thread_id)
    }

    fn replace_thread_root(
        &self,
        old_thread_id: &ThreadId,
        new_root: &ConversationNode,
        replacement_thread: &Thread,
    ) -> Result<()> {
        SessionRepository::replace_thread_root(self, old_thread_id, new_root, replacement_thread)
    }

    fn get_thread_leaf(&self, thread_id: &ThreadId) -> Result<NodeId> {
        SessionRepository::get_thread_leaf(self, thread_id)
    }

    fn get_thread_state(&self, thread_id: &ThreadId) -> Result<ThreadStatus> {
        SessionRepository::get_thread_state(self, thread_id)
    }

    fn reset_inflight_thread_statuses(&self) -> Result<usize> {
        SessionRepository::reset_inflight_thread_statuses(self)
    }
}

impl<T: SessionRepository + ?Sized> BlackboardRepository for T {
    fn insert_blackboard_entry(&self, entry: &BlackboardEntry) -> Result<()> {
        SessionRepository::insert_blackboard_entry(self, entry)
    }

    fn get_blackboard_entry(&self, key: &str) -> Result<Option<BlackboardEntry>> {
        SessionRepository::get_blackboard_entry(self, key)
    }

    fn list_blackboard_entries(&self) -> Result<Vec<BlackboardEntry>> {
        SessionRepository::list_blackboard_entries(self)
    }

    fn delete_blackboard_entry(&self, key: &str) -> Result<bool> {
        SessionRepository::delete_blackboard_entry(self, key)
    }
}

impl<T: SessionRepository + ?Sized> LegacyMigrationPort for T {
    fn migrate_legacy_workspace_for_cwd(&self, anchor: &Path) -> Result<usize> {
        SessionRepository::migrate_legacy_workspace_for_cwd(self, anchor)
    }

    fn migrate_legacy_root_threads_to_profile_roots(
        &self,
        default_profile_id: &str,
    ) -> Result<usize> {
        SessionRepository::migrate_legacy_root_threads_to_profile_roots(self, default_profile_id)
    }
}

impl<T: SessionRepository + ?Sized> SpanRepository for T {
    fn upsert_execution_span(&self, span: &ExecutionSpan) -> Result<()> {
        SessionRepository::upsert_execution_span(self, span)
    }

    fn list_execution_spans(
        &self,
        thread_id: &str,
        max_turns: usize,
    ) -> Result<Vec<ExecutionSpan>> {
        SessionRepository::list_execution_spans(self, thread_id, max_turns)
    }

    fn prune_execution_spans(
        &self,
        thread_id: &str,
        max_turns: usize,
        max_spans: usize,
    ) -> Result<usize> {
        SessionRepository::prune_execution_spans(self, thread_id, max_turns, max_spans)
    }

    fn delete_execution_spans_by_parent(
        &self,
        thread_id: &str,
        parent_span_id: &str,
    ) -> Result<usize> {
        SessionRepository::delete_execution_spans_by_parent(self, thread_id, parent_span_id)
    }
}

impl<T: SessionRepository + ?Sized> RaceRepository for T {
    fn upsert_race(&self, race: &RaceSnapshot) -> Result<()> {
        SessionRepository::upsert_race(self, race)
    }

    fn get_race(&self, race_id: &RaceId) -> Result<Option<RaceSnapshot>> {
        SessionRepository::get_race(self, race_id)
    }

    fn list_races_for_workspace(&self, workspace_root: &str) -> Result<Vec<RaceSnapshot>> {
        SessionRepository::list_races_for_workspace(self, workspace_root)
    }

    fn list_races(&self) -> Result<Vec<RaceSnapshot>> {
        SessionRepository::list_races(self)
    }

    fn find_race_by_racer_thread(&self, thread_id: &ThreadId) -> Result<Option<RaceSnapshot>> {
        SessionRepository::find_race_by_racer_thread(self, thread_id)
    }

    fn delete_race(&self, race_id: &RaceId) -> Result<bool> {
        SessionRepository::delete_race(self, race_id)
    }

    fn reconcile_running_races(&self, now_ms: i64) -> Result<usize> {
        SessionRepository::reconcile_running_races(self, now_ms)
    }
}

impl<T: SessionRepository + ?Sized> SnapshotRepository for T {
    fn insert_snapshot(&self, snapshot: &WorkspaceSnapshot) -> Result<()> {
        SessionRepository::insert_snapshot(self, snapshot)
    }

    fn get_snapshot(&self, snapshot_id: &SnapshotId) -> Result<Option<WorkspaceSnapshot>> {
        SessionRepository::get_snapshot(self, snapshot_id)
    }

    fn list_snapshots_for_thread(&self, thread_id: &ThreadId) -> Result<Vec<WorkspaceSnapshot>> {
        SessionRepository::list_snapshots_for_thread(self, thread_id)
    }

    fn list_snapshots_for_workspace(&self, workspace_root: &str) -> Result<Vec<WorkspaceSnapshot>> {
        SessionRepository::list_snapshots_for_workspace(self, workspace_root)
    }

    fn latest_snapshot_for_thread(
        &self,
        thread_id: &ThreadId,
    ) -> Result<Option<WorkspaceSnapshot>> {
        SessionRepository::latest_snapshot_for_thread(self, thread_id)
    }

    fn set_snapshot_pinned(&self, snapshot_id: &SnapshotId, pinned: bool) -> Result<bool> {
        SessionRepository::set_snapshot_pinned(self, snapshot_id, pinned)
    }

    fn delete_snapshot(&self, snapshot_id: &SnapshotId) -> Result<bool> {
        SessionRepository::delete_snapshot(self, snapshot_id)
    }

    fn prune_snapshots_for_thread(
        &self,
        thread_id: &ThreadId,
        max_snapshots: usize,
    ) -> Result<Vec<WorkspaceSnapshot>> {
        SessionRepository::prune_snapshots_for_thread(self, thread_id, max_snapshots)
    }
}

impl<T: SessionRepository + ?Sized> ReviewInboxRepository for T {
    fn upsert_review_item(&self, input: &UpsertReviewItemInput) -> Result<ReviewItem> {
        SessionRepository::upsert_review_item(self, input)
    }

    fn get_review_item(&self, id: &ReviewItemId) -> Result<Option<ReviewItem>> {
        SessionRepository::get_review_item(self, id)
    }

    fn update_review_item(&self, input: &UpdateReviewItemInput) -> Result<ReviewItem> {
        SessionRepository::update_review_item(self, input)
    }

    fn resolve_review_item(&self, input: &ResolveReviewItemInput) -> Result<ReviewItem> {
        SessionRepository::resolve_review_item(self, input)
    }

    fn list_review_items(&self, filter: &ReviewInboxFilter) -> Result<Vec<ReviewItem>> {
        SessionRepository::list_review_items(self, filter)
    }
}
