use std::path::{Path, PathBuf};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::allocator::WorkspaceError;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AllocatedWorktree {
    pub primary_root: PathBuf,
    pub path: PathBuf,
    pub branch: Option<String>,
    pub base_ref: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct WorktreeDeltaStats {
    pub files_changed: usize,
    pub insertions: usize,
    pub deletions: usize,
    pub dirty: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ApplyPreflightStatus {
    Clean,
    Conflicts(Vec<String>),
    DirtyTarget { dirty_files: usize },
    Unsupported(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApplyPreflightReport {
    pub status: ApplyPreflightStatus,
    pub target_head_moved: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApplyOutcome {
    pub applied: bool,
    pub files_changed: usize,
    pub conflicting_files: Vec<String>,
    pub summary: String,
}

/// Outbound port for allocating isolated racer worktrees, computing base deltas,
/// previewing 3-way patch applications, and applying winning diffs back to a target.
#[async_trait]
pub trait WorktreePatchPort: Send + Sync {
    async fn create_worktree_at_ref(
        &self,
        primary_root: &Path,
        slug: &str,
        branch_name: &str,
        base_ref: Option<&str>,
    ) -> Result<AllocatedWorktree, WorkspaceError>;

    async fn compute_delta_from_base(
        &self,
        worktree_dir: &Path,
        base_ref: Option<&str>,
    ) -> Result<WorktreeDeltaStats, WorkspaceError>;

    async fn preview_apply_3way(
        &self,
        target_dir: &Path,
        base_ref: Option<&str>,
        racer_dir: &Path,
    ) -> Result<ApplyPreflightReport, WorkspaceError>;

    async fn apply_winner_3way(
        &self,
        target_dir: &Path,
        base_ref: Option<&str>,
        racer_dir: &Path,
        allow_dirty_target: bool,
    ) -> Result<ApplyOutcome, WorkspaceError>;
}
