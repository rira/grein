use std::path::{Path, PathBuf};

use crate::allocator::WorkspaceError;
use crate::git_status::RepoGitStatus;
use crate::worktrees::DiscoveredWorktree;

/// Outbound port for managing isolated per-thread workspace directories (git worktrees or shadow copies).
pub trait WorkspaceIsolationPort: Send + Sync {
    fn open_thread_worktree(
        &self,
        workspace_root: &Path,
        thread_id: &str,
        current_cwd: Option<&Path>,
    ) -> Result<PathBuf, WorkspaceError>;

    fn list_worktrees(
        &self,
        search_paths: &[PathBuf],
        preferred_repo_hint: Option<&Path>,
    ) -> Vec<DiscoveredWorktree>;

    fn diff_preview(&self, path: &Path, max_lines: usize) -> String;

    fn remove_worktree(
        &self,
        repo_root: &Path,
        target_path: &Path,
        force: bool,
        delete_branch: bool,
    ) -> Result<Option<String>, WorkspaceError>;

    fn prune_worktrees(&self, repo_hint: &Path) -> Result<String, WorkspaceError>;

    fn as_any(&self) -> Option<&dyn std::any::Any> {
        None
    }
}

/// Outbound port for read-only git repository inspection and tracked/untracked file discovery.
pub trait GitInspectorPort: Send + Sync {
    fn resolve_primary_repo_root(&self, path: &Path) -> Option<PathBuf>;

    fn resolve_worktree_toplevel(&self, path: &Path) -> Option<PathBuf>;

    fn inspect_git_status(&self, path: &Path) -> Option<RepoGitStatus>;

    fn list_workspace_files(&self, root: &Path, max_entries: usize) -> Vec<String>;

    fn remote_org_repo(&self, _path: &Path) -> Option<String> {
        None
    }

    fn resolve_head_commit(&self, path: &Path) -> Option<String> {
        let _ = path;
        None
    }
}
