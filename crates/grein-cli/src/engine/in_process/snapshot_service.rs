use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use grein_acp::permissions::ToolInvocationRequest;
use grein_core::model::{NodeId, SnapshotId, Thread, ThreadId, ThreadKind, ThreadStatus};
use grein_core::port::dto::{
    ContextUsage, CreateSnapshotRequest, EngineStreamEvent, HydratedTurn, RestoreSnapshotRequest,
    RestoreSnapshotResult, RewindAndForkRequest, RewindAndForkResult, SnapshotBackend,
    SnapshotDiffSummary, SnapshotTrigger, WorkspaceSnapshot, DEFAULT_MAX_SNAPSHOTS_PER_THREAD,
};
use grein_workspace::port::{CapturedSnapshot, SnapshotHandle};

use super::super::types::{
    normalize_custom_name, now_epoch_ms, parse_typed_id, storage_err, EngineError,
};
use super::EngineRuntime;

const MAX_TOOL_DEDUP_ENTRIES: usize = 512;
const SNAPSHOT_DIFF_MAX_LINES: usize = 1200;

struct SnapshotMetadata<'a> {
    thread: &'a Thread,
    node_id: Option<NodeId>,
    turn_id: Option<String>,
    tool_call_id: Option<String>,
    tool_name: Option<String>,
    trigger: SnapshotTrigger,
    label: Option<String>,
    pinned: bool,
    cwd: &'a Path,
    workspace_root: String,
}

#[derive(Clone)]
pub(super) struct SnapshotService {
    runtime: Arc<EngineRuntime>,
}

impl SnapshotService {
    pub(super) fn new(runtime: Arc<EngineRuntime>) -> Self {
        Self { runtime }
    }

    pub(super) async fn list_snapshots(
        &self,
        thread_id: Option<&str>,
    ) -> Result<Vec<WorkspaceSnapshot>, EngineError> {
        if let Some(raw) = thread_id.map(str::trim).filter(|s| !s.is_empty()) {
            let tid: ThreadId = parse_typed_id(raw)
                .ok_or_else(|| EngineError::NotFound(format!("thread {raw}")))?;
            return self
                .runtime
                .storage
                .list_snapshots_for_thread(&tid)
                .map_err(storage_err);
        }

        let threads = self.runtime.storage.list_threads().map_err(storage_err)?;
        let mut roots = HashSet::new();
        roots.insert(
            self.runtime
                .resolve_canonical_workspace_root_str(&self.runtime.cwd),
        );
        for thread in &threads {
            if thread.kind != ThreadKind::Group {
                roots.insert(self.runtime.resolve_thread_workspace_root_str(thread));
            }
        }

        let mut seen = HashSet::new();
        let mut all = Vec::new();
        for root in roots {
            let items = self
                .runtime
                .storage
                .list_snapshots_for_workspace(&root)
                .map_err(storage_err)?;
            for snap in items {
                if seen.insert(snap.id) {
                    all.push(snap);
                }
            }
        }
        all.sort_by(|a, b| {
            b.created_at_ms
                .cmp(&a.created_at_ms)
                .then_with(|| b.id.cmp(&a.id))
        });
        Ok(all)
    }

    pub(super) async fn create_snapshot(
        &self,
        req: CreateSnapshotRequest,
    ) -> Result<WorkspaceSnapshot, EngineError> {
        let thread = self
            .runtime
            .storage
            .get_thread(&req.thread_id)
            .map_err(storage_err)?
            .ok_or_else(|| EngineError::NotFound(format!("thread {}", req.thread_id)))?;
        if thread.kind == ThreadKind::Group {
            return Err(EngineError::InvalidParams(format!(
                "cannot create snapshot on a {} thread",
                thread.kind
            )));
        }

        let label = req
            .label
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let cwd = self.runtime.effective_thread_dir(&thread).await;
        let workspace_root = self.runtime.resolve_thread_workspace_root_str(&thread);
        let snapshot_id = SnapshotId::new_v7();
        let id_str = snapshot_id.0.to_string();
        let captured = self
            .runtime
            .worktree_snapshot
            .capture_snapshot(&cwd, &id_str)
            .await
            .map_err(|e| EngineError::Transport(format!("capture_snapshot failed: {e}")))?;

        let snap = build_workspace_snapshot(
            snapshot_id,
            captured,
            SnapshotMetadata {
                thread: &thread,
                node_id: Some(thread.active_leaf_id),
                turn_id: None,
                tool_call_id: None,
                tool_name: None,
                trigger: SnapshotTrigger::Manual,
                label,
                pinned: req.pinned,
                cwd: &cwd,
                workspace_root,
            },
        );
        self.runtime
            .persist_snapshot_and_prune(&snap, &cwd, true)
            .await?;
        Ok(snap)
    }

    pub(super) async fn set_snapshot_pinned(
        &self,
        snapshot_id: SnapshotId,
        pinned: bool,
    ) -> Result<bool, EngineError> {
        let updated = self
            .runtime
            .storage
            .set_snapshot_pinned(&snapshot_id, pinned)
            .map_err(storage_err)?;
        if updated {
            if let Some(snapshot) = self
                .runtime
                .storage
                .get_snapshot(&snapshot_id)
                .map_err(storage_err)?
            {
                self.runtime.emit_tui(EngineStreamEvent::SnapshotCreated {
                    snapshot: Box::new(snapshot),
                });
            }
        }
        Ok(updated)
    }

    pub(super) async fn snapshot_diff(
        &self,
        snapshot_id: &SnapshotId,
        compare_to: Option<&SnapshotId>,
    ) -> Result<SnapshotDiffSummary, EngineError> {
        let snapshot = self
            .runtime
            .storage
            .get_snapshot(snapshot_id)
            .map_err(storage_err)?
            .ok_or_else(|| EngineError::NotFound(format!("snapshot {snapshot_id}")))?;
        let target_snapshot = match compare_to {
            Some(target_id) => Some(
                self.runtime
                    .storage
                    .get_snapshot(target_id)
                    .map_err(storage_err)?
                    .ok_or_else(|| EngineError::NotFound(format!("snapshot {target_id}")))?,
            ),
            None => None,
        };

        if let Some(ref target) = target_snapshot {
            if target.workspace_root != snapshot.workspace_root {
                return Err(EngineError::InvalidParams(
                    "Cannot diff snapshots from different workspaces".to_string(),
                ));
            }
        }

        let cwd = if compare_to.is_none() {
            match self.runtime.storage.get_thread(&snapshot.thread_id).map_err(storage_err)? {
                Some(thread) => {
                    let dir = self.runtime.effective_thread_dir(&thread).await;
                    let is_dir = tokio::fs::metadata(&dir).await.is_ok_and(|m| m.is_dir());
                    let matches_root = if is_dir {
                        let (rt, d) = (Arc::clone(&self.runtime), dir.clone());
                        tokio::task::spawn_blocking(move || rt.resolve_canonical_workspace_root_str(&d))
                            .await
                            .is_ok_and(|r| r == snapshot.workspace_root)
                    } else {
                        false
                    };
                    if matches_root { dir } else { self.runtime.resolve_snapshot_anchor_dir(&snapshot).await }
                }
                None => self.runtime.resolve_snapshot_anchor_dir(&snapshot).await,
            }
        } else {
            self.runtime.resolve_snapshot_anchor_dir(&snapshot).await
        };
        let from_handle = snapshot_to_handle(&snapshot);
        let to_handle = target_snapshot.as_ref().map(snapshot_to_handle);
        let diff = self
            .runtime
            .worktree_snapshot
            .diff_snapshots(
                &cwd,
                &from_handle,
                to_handle.as_ref(),
                SNAPSHOT_DIFF_MAX_LINES,
            )
            .await
            .map_err(|e| EngineError::Transport(format!("snapshot_diff failed: {e}")))?;

        Ok(SnapshotDiffSummary {
            snapshot_id: *snapshot_id,
            compare_to_snapshot_id: compare_to.copied(),
            files_changed: diff.files_changed,
            insertions: diff.insertions,
            deletions: diff.deletions,
            diff_text: diff.diff_text,
            truncated: diff.truncated,
        })
    }

    pub(super) async fn rewind_and_fork_snapshot(
        &self,
        req: RewindAndForkRequest,
    ) -> Result<RewindAndForkResult, EngineError> {
        let snapshot = self
            .runtime
            .storage
            .get_snapshot(&req.snapshot_id)
            .map_err(storage_err)?
            .ok_or_else(|| EngineError::NotFound(format!("snapshot {}", req.snapshot_id)))?;
        let source = self
            .runtime
            .storage
            .get_thread(&snapshot.thread_id)
            .map_err(storage_err)?
            .ok_or_else(|| EngineError::NotFound(format!("thread {}", snapshot.thread_id)))?;
        if source.kind != ThreadKind::Agent {
            return Err(EngineError::InvalidParams(format!(
                "cannot rewind-and-fork from a {} thread",
                source.kind
            )));
        }

        let explicit_custom = normalize_custom_name(req.title.as_deref());
        let existing_threads = self.runtime.storage.list_threads().map_err(storage_err)?;
        let non_group_count = existing_threads
            .iter()
            .filter(|t| t.kind != ThreadKind::Group)
            .count();
        let default_title = format!("Branch {}", non_group_count + 1);
        let anchor_node = match snapshot.node_id {
            Some(nid)
                if self
                    .runtime
                    .storage
                    .get_node(&nid)
                    .map_err(storage_err)?
                    .is_some() =>
            {
                nid
            }
            _ => source.active_leaf_id,
        };
        let profile_id = self.runtime.resolve_thread_profile_id(&source);

        let anchor_dir = self.runtime.resolve_snapshot_anchor_dir(&snapshot).await;
        let tail_hex = SnapshotId::new_v7().0.simple().to_string();
        let short = &tail_hex[tail_hex.len().saturating_sub(12)..];
        let slug = format!("snap-{short}");
        let branch_name = format!("grein/{slug}");
        let handle = snapshot_to_handle(&snapshot);

        let alloc = self
            .runtime
            .worktree_snapshot
            .fork_worktree_from_snapshot(&anchor_dir, &handle, &slug, &branch_name)
            .await
            .map_err(|e| {
                EngineError::Transport(format!("fork_worktree_from_snapshot failed: {e}"))
            })?;

        let wt_str = alloc.path.to_string_lossy().into_owned();
        let workspace_root = self
            .runtime
            .resolve_fork_workspace_root(Some(&source), Some(&wt_str));

        let created = match self.runtime.insert_new_thread_with_anchor_and_profile(
            anchor_node,
            default_title,
            explicit_custom,
            Some(source.id),
            ThreadKind::Agent,
            Some(wt_str.clone()),
            source.agent_provider.clone(),
            workspace_root,
            Some(profile_id),
        ) {
            Ok(thread) => thread,
            Err(err) => {
                let workspace = Arc::clone(&self.runtime.workspace);
                let primary_root = alloc.primary_root.clone();
                let wt_path = alloc.path.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    workspace.remove_worktree(&primary_root, &wt_path, true, true)
                })
                .await;
                return Err(err);
            }
        };

        let summary = self
            .runtime
            .emit_thread_created_with_turns(&created, false, Vec::new())
            .await?;

        Ok(RewindAndForkResult {
            snapshot,
            thread_id: created.id,
            title: summary.custom_name.unwrap_or(summary.title),
            worktree_path: wt_str,
            branch_name: alloc.branch,
        })
    }

    async fn collect_same_dir_lock_ids(
        &self,
        threads: &[Thread],
        target_thread_id: &ThreadId,
        canon_cwd: &Path,
    ) -> Vec<String> {
        let mut canon_cache: HashMap<PathBuf, PathBuf> = HashMap::new();
        let mut lock_ids = Vec::new();
        for t in threads.iter().filter(|t| t.kind != ThreadKind::Group) {
            let raw = self.runtime.raw_thread_dir(t);
            let matched = if let Some(cached) = canon_cache.get(&raw) {
                cached == canon_cwd
            } else {
                let resolved = tokio::fs::canonicalize(&raw).await.unwrap_or_else(|_| raw.clone());
                let is_eq = resolved == canon_cwd;
                canon_cache.insert(raw, resolved);
                is_eq
            };
            if matched {
                lock_ids.push(t.id.0.to_string());
            }
        }
        let target_str = target_thread_id.0.to_string();
        if !lock_ids.contains(&target_str) {
            lock_ids.push(target_str);
        }
        lock_ids.sort();
        lock_ids.dedup();
        lock_ids
    }

    pub(super) async fn restore_snapshot(
        &self,
        req: RestoreSnapshotRequest,
    ) -> Result<RestoreSnapshotResult, EngineError> {
        let (_turn_guards, target_snapshot, thread, cwd) = loop {
            let initial_snapshot = self
                .runtime
                .storage
                .get_snapshot(&req.snapshot_id)
                .map_err(storage_err)?
                .ok_or_else(|| EngineError::NotFound(format!("snapshot {}", req.snapshot_id)))?;
            let initial_thread = self
                .runtime
                .storage
                .get_thread(&initial_snapshot.thread_id)
                .map_err(storage_err)?
                .ok_or_else(|| {
                    EngineError::NotFound(format!("thread {}", initial_snapshot.thread_id))
                })?;
            let initial_canon_cwd = self.runtime.effective_thread_dir(&initial_thread).await;
            let initial_threads = self.runtime.storage.list_threads().map_err(storage_err)?;
            let lock_ids = self
                .collect_same_dir_lock_ids(
                    &initial_threads,
                    &initial_snapshot.thread_id,
                    &initial_canon_cwd,
                )
                .await;
            let mut guards = Vec::with_capacity(lock_ids.len());
            for id in &lock_ids {
                guards.push(self.runtime.acquire_thread_turn_lock(id).await?);
            }

            let fresh_snapshot = self
                .runtime
                .storage
                .get_snapshot(&req.snapshot_id)
                .map_err(storage_err)?
                .ok_or_else(|| EngineError::NotFound(format!("snapshot {}", req.snapshot_id)))?;
            let fresh_thread = self
                .runtime
                .storage
                .get_thread(&fresh_snapshot.thread_id)
                .map_err(storage_err)?
                .ok_or_else(|| {
                    EngineError::NotFound(format!("thread {}", fresh_snapshot.thread_id))
                })?;
            let fresh_canon_cwd = self.runtime.effective_thread_dir(&fresh_thread).await;
            let fresh_threads = self.runtime.storage.list_threads().map_err(storage_err)?;
            let fresh_lock_ids = self
                .collect_same_dir_lock_ids(
                    &fresh_threads,
                    &fresh_snapshot.thread_id,
                    &fresh_canon_cwd,
                )
                .await;
            if fresh_lock_ids == lock_ids {
                break (guards, fresh_snapshot, fresh_thread, fresh_canon_cwd);
            }
        };

        if thread.kind == ThreadKind::Group {
            return Err(EngineError::InvalidParams(format!(
                "cannot restore snapshot on a {} thread",
                thread.kind
            )));
        }
        if !cwd.is_dir() {
            return Err(EngineError::InvalidParams(format!(
                "thread {} workspace directory does not exist: {}",
                thread.id,
                cwd.display()
            )));
        }

        let canonical_id = thread.id.0.to_string();
        let ws_root = self.runtime.resolve_canonical_workspace_root_str(&cwd);
        if ws_root != target_snapshot.workspace_root {
            return Err(EngineError::InvalidParams(format!(
                "snapshot {} workspace root ({}) does not match current directory workspace root ({})",
                target_snapshot.id, target_snapshot.workspace_root, ws_root
            )));
        }

        let target_node = if req.restore_conversation {
            let node = target_snapshot.node_id.ok_or_else(|| {
                EngineError::InvalidParams(format!(
                    "snapshot {} has no anchored conversation node",
                    target_snapshot.id
                ))
            })?;
            let trunk = self
                .runtime
                .storage
                .get_trunk_path(&node)
                .map_err(storage_err)?;
            if !trunk.iter().any(|n| n.id == thread.parent_node_id) {
                return Err(EngineError::InvalidParams(format!(
                    "snapshot {} conversation node {} is outside thread {} ancestry",
                    target_snapshot.id, node, thread.id
                )));
            }
            Some(node)
        } else {
            None
        };

        let safety_id = SnapshotId::new_v7();
        let safety_captured = self
            .runtime
            .worktree_snapshot
            .capture_snapshot(&cwd, &safety_id.0.to_string())
            .await
            .map_err(|e| EngineError::Transport(format!("pre-restore snapshot failed: {e}")))?;
        let safety_snapshot = build_workspace_snapshot(
            safety_id,
            safety_captured,
            SnapshotMetadata {
                thread: &thread,
                node_id: Some(thread.active_leaf_id),
                turn_id: None,
                tool_call_id: None,
                tool_name: None,
                trigger: SnapshotTrigger::PreRestore,
                label: Some("Pre-restore safety checkpoint".to_string()),
                pinned: false,
                cwd: &cwd,
                workspace_root: ws_root,
            },
        );
        self.runtime
            .persist_snapshot_and_prune(&safety_snapshot, &cwd, false)
            .await?;

        if target_node.is_some() {
            self.runtime
                .reset_thread_acp_session(thread.id, &canonical_id)
                .await?;
            self.runtime.turn_queues.clear_for_thread(&canonical_id);
        }

        let target_handle = snapshot_to_handle(&target_snapshot);
        let stats = self
            .runtime
            .worktree_snapshot
            .restore_snapshot_in_place(&cwd, &target_handle)
            .await
            .map_err(|e| {
                EngineError::Transport(format!("restore_snapshot_in_place failed: {e}"))
            })?;

        self.runtime
            .prune_thread_snapshots_and_emit(&thread.id)
            .await;

        if let Some(target_node) = target_node {
            self.rewind_thread_conversation(&thread, &canonical_id, target_node)?;
        }

        self.runtime.diff_stat_refresh.trigger_refresh(&canonical_id);
        let meta = self.runtime.compute_thread_metadata_async().await?;
        if !meta.is_empty() {
            self.runtime
                .emit_tui(EngineStreamEvent::ThreadMetadataUpdated { meta });
        }

        Ok(RestoreSnapshotResult {
            snapshot: target_snapshot,
            safety_snapshot: Some(safety_snapshot),
            files_restored: stats.files_restored,
            files_removed: stats.files_removed,
            conversation_restored: req.restore_conversation,
            summary: format!(
                "Restored {} file(s), removed {} file(s)",
                stats.files_restored, stats.files_removed
            ),
        })
    }

    fn rewind_thread_conversation(
        &self,
        thread: &Thread,
        canonical_id: &str,
        target_node: NodeId,
    ) -> Result<(), EngineError> {
        self.runtime
            .storage
            .update_thread_leaf(&thread.id, &target_node)
            .map_err(storage_err)?;
        self.runtime
            .storage
            .update_thread_status(&thread.id, ThreadStatus::Idle)
            .map_err(storage_err)?;
        {
            let mut state = self.runtime.lock()?;
            state.last_node = Some(target_node);
            state.pending_thread_config.remove(canonical_id);
        }

        let refreshed = self
            .runtime
            .storage
            .get_thread(&thread.id)
            .map_err(storage_err)?
            .ok_or_else(|| EngineError::NotFound(format!("thread {}", thread.id)))?;
        let turns: Vec<HydratedTurn> = self
            .runtime
            .load_thread_turns(&refreshed)?
            .into_iter()
            .map(|entry| HydratedTurn {
                id: entry.node_id,
                role: entry.role,
                content: entry.content,
            })
            .collect();

        self.runtime
            .emit_tui(EngineStreamEvent::ThreadTranscriptUpdated {
                thread_id: canonical_id.to_string(),
                turns,
            });
        self.runtime.emit_tui(EngineStreamEvent::TurnQueueUpdated {
            thread_id: canonical_id.to_string(),
            queued: Vec::new(),
            paused: false,
        });
        self.runtime.emit_tui(EngineStreamEvent::PlanUpdated {
            thread_id: canonical_id.to_string(),
            entries: Vec::new(),
        });
        self.runtime
            .emit_tui(EngineStreamEvent::ContextUsageUpdated {
                thread_id: canonical_id.to_string(),
                usage: ContextUsage::new(0, 0),
            });
        self.runtime.emit_tui(EngineStreamEvent::AgentMetaUpdated {
            thread_id: canonical_id.to_string(),
            model: None,
            mode: None,
            effort: None,
        });
        self.runtime
            .emit_tui(EngineStreamEvent::AgentConfigUpdated {
                thread_id: canonical_id.to_string(),
                config_options: Vec::new(),
            });
        self.runtime
            .emit_tui(EngineStreamEvent::AgentCommandsUpdated {
                thread_id: canonical_id.to_string(),
                commands: Vec::new(),
            });
        self.runtime
            .emit_tui(EngineStreamEvent::ThreadStatusChanged {
                thread_id: canonical_id.to_string(),
                status: "idle".to_string(),
            });
        Ok(())
    }
}

impl EngineRuntime {
    pub(super) async fn capture_pre_turn_snapshot(
        &self,
        thread: &Thread,
        user_node_id: NodeId,
        parent_leaf: NodeId,
    ) {
        if thread.kind == ThreadKind::Group {
            return;
        }
        let cwd = self.effective_thread_dir(thread).await;
        let workspace_root = self.resolve_thread_workspace_root_str(thread);
        let snapshot_id = SnapshotId::new_v7();
        let captured = match self
            .worktree_snapshot
            .capture_snapshot(&cwd, &snapshot_id.0.to_string())
            .await
        {
            Ok(captured) => captured,
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    thread_id = %thread.id,
                    "failed to capture pre-turn snapshot"
                );
                return;
            }
        };

        let snap = build_workspace_snapshot(
            snapshot_id,
            captured,
            SnapshotMetadata {
                thread,
                node_id: Some(parent_leaf),
                turn_id: Some(user_node_id.0.to_string()),
                tool_call_id: None,
                tool_name: None,
                trigger: SnapshotTrigger::TurnStart,
                label: None,
                pinned: false,
                cwd: &cwd,
                workspace_root,
            },
        );
        if let Err(err) = self.persist_snapshot_and_prune(&snap, &cwd, true).await {
            tracing::warn!(
                error = %err,
                thread_id = %thread.id,
                "failed to persist pre-turn snapshot"
            );
        }
    }

    pub(super) async fn capture_pre_tool_snapshot(
        &self,
        thread_id: &str,
        tool_call_id: &str,
        tool_name: &str,
        kind: Option<&str>,
        claude_tool_name: Option<&str>,
        raw_input: &serde_json::Value,
    ) {
        let mut req = ToolInvocationRequest::new(tool_name, raw_input.clone());
        if let Some(k) = kind {
            req = req.with_kind(k);
        }
        if let Some(cn) = claude_tool_name {
            req = req.with_claude_tool_name(cn);
        }
        if !req.is_write_tool() && !req.is_command_tool() {
            return;
        }
        if !tool_call_id.is_empty() && self.has_pre_tool_dedup(thread_id, tool_call_id) {
            return;
        }

        let Some(tid) = parse_typed_id::<ThreadId>(thread_id) else {
            return;
        };
        let Ok(Some(thread)) = self.storage.get_thread(&tid) else {
            return;
        };
        if thread.kind == ThreadKind::Group {
            return;
        }

        let cwd = self.effective_thread_dir(&thread).await;
        let workspace_root = self.resolve_thread_workspace_root_str(&thread);
        let snapshot_id = SnapshotId::new_v7();
        let captured = match self
            .worktree_snapshot
            .capture_snapshot(&cwd, &snapshot_id.0.to_string())
            .await
        {
            Ok(captured) => captured,
            Err(err) => {
                tracing::warn!(error = %err, thread_id = %thread_id, tool_call_id = %tool_call_id, "failed to capture pre-tool snapshot");
                return;
            }
        };

        if !tool_call_id.is_empty() && !self.record_pre_tool_dedup(thread_id, tool_call_id) {
            let _ = self
                .worktree_snapshot
                .delete_snapshot(&cwd, &captured.handle)
                .await;
            return;
        }

        if let Ok(Some(latest)) = self.storage.latest_snapshot_for_thread(&tid) {
            if self.is_redundant_pre_tool_capture(&cwd, &latest, &captured.handle).await {
                let _ = self.worktree_snapshot.delete_snapshot(&cwd, &captured.handle).await;
                return;
            }
        }

        let turn_id = matches!(
            thread.status,
            ThreadStatus::Streaming | ThreadStatus::PermissionRequired
        )
        .then(|| thread.active_leaf_id.0.to_string());
        let resolved_tool_name = claude_tool_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(tool_name)
            .to_string();

        let snap = build_workspace_snapshot(
            snapshot_id,
            captured,
            SnapshotMetadata {
                thread: &thread,
                node_id: Some(thread.active_leaf_id),
                turn_id,
                tool_call_id: (!tool_call_id.is_empty()).then(|| tool_call_id.to_string()),
                tool_name: Some(resolved_tool_name),
                trigger: SnapshotTrigger::PreEdit,
                label: None,
                pinned: false,
                cwd: &cwd,
                workspace_root,
            },
        );
        if let Err(err) = self.persist_snapshot_and_prune(&snap, &cwd, true).await {
            tracing::warn!(error = %err, thread_id = %thread_id, "failed to persist pre-tool snapshot");
        }
    }

    pub(super) async fn cleanup_threads_snapshots_on_delete(&self, threads: &[Thread]) {
        let mut by_anchor: HashMap<PathBuf, Vec<SnapshotHandle>> = HashMap::new();
        for thread in threads {
            for snap in self
                .storage
                .list_snapshots_for_thread(&thread.id)
                .unwrap_or_default()
            {
                let anchor = self.resolve_snapshot_anchor_dir(&snap).await;
                by_anchor
                    .entry(anchor)
                    .or_default()
                    .push(snapshot_to_handle(&snap));
            }
        }
        for (anchor, handles) in by_anchor {
            if let Err(err) = self
                .worktree_snapshot
                .delete_snapshots_batch(&anchor, &handles)
                .await
            {
                tracing::debug!(error = %err, count = handles.len(), "failed to batch-delete snapshot backing refs on thread delete");
            }
        }
    }

    fn has_pre_tool_dedup(&self, thread_id: &str, tool_call_id: &str) -> bool {
        let Ok(guard) = self.snapshot_dedup.lock() else {
            return false;
        };
        guard
            .iter()
            .any(|(tid, cid)| tid == thread_id && cid == tool_call_id)
    }

    fn record_pre_tool_dedup(&self, thread_id: &str, tool_call_id: &str) -> bool {
        let Ok(mut guard) = self.snapshot_dedup.lock() else {
            return true;
        };
        if guard
            .iter()
            .any(|(tid, cid)| tid == thread_id && cid == tool_call_id)
        {
            return false;
        }
        if guard.len() >= MAX_TOOL_DEDUP_ENTRIES {
            guard.pop_front();
        }
        guard.push_back((thread_id.to_string(), tool_call_id.to_string()));
        true
    }

    async fn is_redundant_pre_tool_capture(
        &self,
        cwd: &Path,
        latest: &WorkspaceSnapshot,
        captured: &SnapshotHandle,
    ) -> bool {
        if let (Some(prev), Some(curr)) = (&latest.tree_oid, &captured.tree_oid) {
            if prev == curr {
                return true;
            }
        }
        if !captured.backend_is_git
            && latest.shadow_path.is_some()
            && captured.shadow_path.is_some()
        {
            let latest_handle = snapshot_to_handle(latest);
            if let Ok(diff) = self
                .worktree_snapshot
                .diff_snapshots(cwd, &latest_handle, Some(captured), 4)
                .await
            {
                return diff.files_changed == 0 && diff.diff_text.is_empty();
            }
        }
        false
    }

    async fn persist_snapshot_and_prune(
        &self,
        snap: &WorkspaceSnapshot,
        cwd: &Path,
        prune_now: bool,
    ) -> Result<(), EngineError> {
        if let Err(err) = self.storage.insert_snapshot(snap) {
            let _ = self
                .worktree_snapshot
                .delete_snapshot(cwd, &snapshot_to_handle(snap))
                .await;
            return Err(storage_err(err));
        }

        self.emit_tui(EngineStreamEvent::SnapshotCreated {
            snapshot: Box::new(snap.clone()),
        });
        if prune_now {
            self.prune_thread_snapshots_and_emit(&snap.thread_id).await;
        }
        Ok(())
    }

    async fn prune_thread_snapshots_and_emit(&self, thread_id: &ThreadId) {
        let Ok(pruned) = self
            .storage
            .prune_snapshots_for_thread(thread_id, DEFAULT_MAX_SNAPSHOTS_PER_THREAD)
        else {
            return;
        };
        if pruned.is_empty() {
            return;
        }
        let mut pruned_ids = Vec::with_capacity(pruned.len());
        let mut by_anchor: HashMap<PathBuf, Vec<SnapshotHandle>> = HashMap::new();
        for old in pruned {
            pruned_ids.push(old.id);
            let anchor = self.resolve_snapshot_anchor_dir(&old).await;
            by_anchor
                .entry(anchor)
                .or_default()
                .push(snapshot_to_handle(&old));
        }
        for (anchor, handles) in by_anchor {
            let _ = self
                .worktree_snapshot
                .delete_snapshots_batch(&anchor, &handles)
                .await;
        }
        self.emit_tui(EngineStreamEvent::SnapshotPruned {
            thread_id: thread_id.0.to_string(),
            snapshot_ids: pruned_ids,
        });
    }

    async fn resolve_snapshot_anchor_dir(&self, snap: &WorkspaceSnapshot) -> PathBuf {
        let wt = Path::new(&snap.worktree_path);
        if tokio::fs::metadata(wt).await.is_ok_and(|m| m.is_dir()) {
            return wt.to_path_buf();
        }
        let ws = Path::new(&snap.workspace_root);
        if tokio::fs::metadata(ws).await.is_ok_and(|m| m.is_dir()) {
            return ws.to_path_buf();
        }
        self.cwd.clone()
    }
}

fn build_workspace_snapshot(
    snapshot_id: SnapshotId,
    captured: CapturedSnapshot,
    meta: SnapshotMetadata<'_>,
) -> WorkspaceSnapshot {
    let backend = if captured.handle.backend_is_git {
        SnapshotBackend::GitTree
    } else {
        SnapshotBackend::ShadowCopy
    };
    WorkspaceSnapshot {
        id: snapshot_id,
        thread_id: meta.thread.id,
        node_id: meta.node_id,
        turn_id: meta.turn_id,
        tool_call_id: meta.tool_call_id,
        tool_name: meta.tool_name,
        trigger: meta.trigger,
        label: meta.label,
        workspace_root: meta.workspace_root,
        worktree_path: meta.cwd.to_string_lossy().into_owned(),
        backend,
        git_ref: captured.handle.git_ref,
        commit_oid: captured.handle.commit_oid,
        tree_oid: captured.handle.tree_oid,
        base_head_oid: captured.base_head_oid,
        base_branch: captured.base_branch,
        shadow_path: captured
            .handle
            .shadow_path
            .map(|p| p.to_string_lossy().into_owned()),
        files_changed: captured.files_changed,
        insertions: captured.insertions,
        deletions: captured.deletions,
        pinned: meta.pinned,
        created_at_ms: i64::try_from(now_epoch_ms()).unwrap_or(i64::MAX),
    }
}

fn snapshot_to_handle(snap: &WorkspaceSnapshot) -> SnapshotHandle {
    SnapshotHandle {
        snapshot_id: snap.id.0.to_string(),
        backend_is_git: snap.backend == SnapshotBackend::GitTree,
        git_ref: snap.git_ref.clone(),
        commit_oid: snap.commit_oid.clone(),
        tree_oid: snap.tree_oid.clone(),
        shadow_path: snap.shadow_path.as_deref().map(PathBuf::from),
    }
}
