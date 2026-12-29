use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::allocator::WorkspaceError;
use crate::port::AllocatedWorktree;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotHandle {
    pub snapshot_id: String,
    pub backend_is_git: bool,
    pub git_ref: Option<String>,
    pub commit_oid: Option<String>,
    pub tree_oid: Option<String>,
    pub shadow_path: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapturedSnapshot {
    pub handle: SnapshotHandle,
    pub base_head_oid: Option<String>,
    pub base_branch: Option<String>,
    pub files_changed: usize,
    pub insertions: usize,
    pub deletions: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotRestoreStats {
    pub files_restored: usize,
    pub files_removed: usize,
    pub was_noop: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotDiffOutput {
    pub files_changed: usize,
    pub insertions: usize,
    pub deletions: usize,
    pub diff_text: String,
    pub truncated: bool,
}

/// Outbound port for capturing, restoring, forking, diffing, and deleting
/// point-in-time workspace snapshots across git and shadow backends.
#[async_trait]
pub trait WorkspaceSnapshotPort: Send + Sync {
    async fn capture_snapshot(
        &self,
        worktree_dir: &Path,
        snapshot_id: &str,
    ) -> Result<CapturedSnapshot, WorkspaceError>;

    async fn capture_snapshot_cancellable(
        &self,
        worktree_dir: &Path,
        snapshot_id: &str,
        _cancel: Arc<AtomicBool>,
    ) -> Result<CapturedSnapshot, WorkspaceError> {
        self.capture_snapshot(worktree_dir, snapshot_id).await
    }

    async fn restore_snapshot_in_place(
        &self,
        worktree_dir: &Path,
        handle: &SnapshotHandle,
    ) -> Result<SnapshotRestoreStats, WorkspaceError>;

    async fn fork_worktree_from_snapshot(
        &self,
        primary_root: &Path,
        handle: &SnapshotHandle,
        slug: &str,
        branch_name: &str,
    ) -> Result<AllocatedWorktree, WorkspaceError>;

    async fn diff_snapshots(
        &self,
        worktree_dir: &Path,
        from: &SnapshotHandle,
        to: Option<&SnapshotHandle>,
        max_lines: usize,
    ) -> Result<SnapshotDiffOutput, WorkspaceError>;

    async fn delete_snapshot(
        &self,
        primary_root: &Path,
        handle: &SnapshotHandle,
    ) -> Result<(), WorkspaceError>;

    async fn delete_snapshots_batch(
        &self,
        primary_root: &Path,
        handles: &[SnapshotHandle],
    ) -> Result<(), WorkspaceError> {
        for handle in handles {
            self.delete_snapshot(primary_root, handle).await?;
        }
        Ok(())
    }

    fn as_any(&self) -> Option<&dyn std::any::Any> {
        None
    }
}
