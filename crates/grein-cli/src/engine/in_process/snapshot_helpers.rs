use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use grein_acp::permissions::ToolInvocationRequest;
use grein_core::model::{NodeId, SnapshotId, Thread, ThreadId, ThreadKind, ThreadStatus};
use grein_core::port::dto::{
    EngineStreamEvent, SnapshotBackend, SnapshotTrigger, WorkspaceSnapshot,
    DEFAULT_MAX_SNAPSHOTS_PER_THREAD,
};
use grein_workspace::port::{CapturedSnapshot, SnapshotHandle};

use super::super::types::{now_epoch_ms, parse_typed_id, storage_err, EngineError};
use super::EngineRuntime;

const MAX_TOOL_DEDUP_ENTRIES: usize = 512;

pub(super) struct SnapshotMetadata<'a> {
    pub(super) thread: &'a Thread,
    pub(super) node_id: Option<NodeId>,
    pub(super) turn_id: Option<String>,
    pub(super) tool_call_id: Option<String>,
    pub(super) tool_name: Option<String>,
    pub(super) trigger: SnapshotTrigger,
    pub(super) label: Option<String>,
    pub(super) pinned: bool,
    pub(super) cwd: &'a Path,
    pub(super) workspace_root: String,
}

impl EngineRuntime {
    pub(super) async fn capture_pre_turn_snapshot(
        &self,
        thread: &Thread,
        user_node_id: NodeId,
        parent_leaf: NodeId,
        cancel: Arc<AtomicBool>,
    ) {
        if thread.kind == ThreadKind::Group || cancel.load(Ordering::SeqCst) {
            return;
        }
        let cwd = self.effective_thread_dir(thread).await;
        let workspace_root = self.resolve_thread_workspace_root_str(thread);
        let snapshot_id = SnapshotId::new_v7();
        let captured = match self
            .worktree_snapshot
            .capture_snapshot_cancellable(&cwd, &snapshot_id.0.to_string(), Arc::clone(&cancel))
            .await
        {
            Ok(captured) => captured,
            Err(err) => {
                if cancel.load(Ordering::SeqCst) {
                    return;
                }
                tracing::warn!(
                    error = %err,
                    thread_id = %thread.id,
                    "failed to capture pre-turn snapshot"
                );
                return;
            }
        };
        if cancel.load(Ordering::SeqCst) {
            return;
        }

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
            if self
                .is_redundant_pre_tool_capture(&cwd, &latest, &captured.handle)
                .await
            {
                let _ = self
                    .worktree_snapshot
                    .delete_snapshot(&cwd, &captured.handle)
                    .await;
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

    pub(super) async fn persist_snapshot_and_prune(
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

    pub(super) async fn prune_thread_snapshots_and_emit(&self, thread_id: &ThreadId) {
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

    pub(super) async fn resolve_snapshot_anchor_dir(&self, snap: &WorkspaceSnapshot) -> PathBuf {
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

pub(super) fn build_workspace_snapshot(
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

pub(super) fn snapshot_to_handle(snap: &WorkspaceSnapshot) -> SnapshotHandle {
    SnapshotHandle {
        snapshot_id: snap.id.0.to_string(),
        backend_is_git: snap.backend == SnapshotBackend::GitTree,
        git_ref: snap.git_ref.clone(),
        commit_oid: snap.commit_oid.clone(),
        tree_oid: snap.tree_oid.clone(),
        shadow_path: snap.shadow_path.as_deref().map(PathBuf::from),
    }
}
