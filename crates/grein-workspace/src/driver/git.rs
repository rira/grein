use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;

use crate::allocator::{validate_thread_id, ThreadId, WorkspaceError, WorktreeAllocator};
use crate::files::list_workspace_files;
use crate::git::{inspect_git_remote_org_repo, GitError, GitRepository};
use crate::git_status::{inspect_git_status, RepoGitStatus};
use crate::port::{
    AllocatedWorktree, ApplyOutcome, ApplyPreflightReport, CapturedSnapshot, GitInspectorPort,
    SnapshotDiffOutput, SnapshotHandle, SnapshotRestoreStats, WorkspaceIsolationPort,
    WorkspaceSnapshotPort, WorktreeDeltaStats, WorktreePatchPort,
};
use crate::worktrees::{
    list_worktrees_across_paths_with_bases, prune_worktrees as git_prune_worktrees,
    remove_worktree_with_bases as git_remove_worktree_with_bases,
    resolve_head_commit as git_resolve_head_commit, resolve_primary_repo_root,
    resolve_worktree_toplevel, worktree_diff_preview, DiscoveredWorktree,
};

pub type EnvLookup = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;
pub type WorktreesBaseResolver = Arc<dyn Fn(&Path) -> Option<PathBuf> + Send + Sync>;

/// Git-worktree implementation of [`WorkspaceIsolationPort`] backed by [`WorktreeAllocator`] and [`crate::worktrees`].
#[derive(Clone, Default)]
pub struct GitWorktreeDriver {
    worktrees_base: Option<PathBuf>,
    env_lookup: Option<EnvLookup>,
    worktrees_resolver: Option<WorktreesBaseResolver>,
}

impl fmt::Debug for GitWorktreeDriver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GitWorktreeDriver")
            .field("worktrees_base", &self.worktrees_base)
            .field("has_env_lookup", &self.env_lookup.is_some())
            .field("has_worktrees_resolver", &self.worktrees_resolver.is_some())
            .finish()
    }
}

impl GitWorktreeDriver {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_worktrees_base(base: impl Into<PathBuf>) -> Self {
        Self {
            worktrees_base: Some(base.into()),
            env_lookup: None,
            worktrees_resolver: None,
        }
    }

    pub fn with_env_lookup(env_lookup: EnvLookup) -> Self {
        Self {
            worktrees_base: None,
            env_lookup: Some(env_lookup),
            worktrees_resolver: None,
        }
    }

    pub fn with_worktrees_resolver(resolver: WorktreesBaseResolver) -> Self {
        Self {
            worktrees_base: None,
            env_lookup: None,
            worktrees_resolver: Some(resolver),
        }
    }

    fn resolve_default_worktrees_base_dir(&self) -> PathBuf {
        if let Some(lookup) = &self.env_lookup {
            let grein_data = lookup("GREIN_DATA_DIR");
            let xdg_data = lookup("XDG_DATA_HOME");
            let home = lookup("HOME");
            return grein_core::paths::resolve_default_worktrees_base_from_env(
                grein_data.as_deref(),
                xdg_data.as_deref(),
                home.as_deref(),
            );
        }
        grein_core::paths::default_worktrees_base_dir()
    }

    fn resolve_worktrees_base_dir_for_repo(&self, primary_root: &Path) -> PathBuf {
        if let Some(base) = &self.worktrees_base {
            return base.clone();
        }
        if let Some(resolver) = &self.worktrees_resolver {
            if let Some(resolved) = resolver(primary_root) {
                return resolved;
            }
        }
        if let Some(lookup) = &self.env_lookup {
            let grein_wt = lookup("GREIN_WORKTREE_DIR");
            let grein_data = lookup("GREIN_DATA_DIR");
            let xdg_data = lookup("XDG_DATA_HOME");
            let home = lookup("HOME");
            return grein_core::paths::resolve_worktrees_base_from_env(
                grein_wt.as_deref(),
                grein_data.as_deref(),
                xdg_data.as_deref(),
                home.as_deref(),
            );
        }
        grein_core::paths::worktrees_base_dir()
    }

    fn resolve_validated_worktrees_base(
        &self,
        primary_root: &Path,
    ) -> Result<PathBuf, WorkspaceError> {
        let raw_base = self.resolve_worktrees_base_dir_for_repo(primary_root);
        let validated = if let Some(lookup) = &self.env_lookup {
            let home = lookup("HOME")
                .filter(|h| !h.trim().is_empty())
                .map(PathBuf::from);
            grein_core::paths::validate_worktree_root_for_repo_with_home(
                &raw_base,
                primary_root,
                home.as_deref(),
            )
        } else {
            grein_core::paths::validate_worktree_root_for_repo(&raw_base, primary_root)
        };
        validated.map_err(|err| {
            WorkspaceError::GitError(format!(
                "invalid worktree root '{}': {err}",
                raw_base.display()
            ))
        })
    }

    fn managed_worktrees_dirs_for_repo(&self, primary_root: &Path) -> Vec<PathBuf> {
        if let Some(base) = &self.worktrees_base {
            return vec![grein_core::paths::worktrees_dir_for_repo_with_base(
                base,
                primary_root,
            )];
        }
        let mut dirs = Vec::with_capacity(2);
        if let Ok(validated_base) = self.resolve_validated_worktrees_base(primary_root) {
            dirs.push(grein_core::paths::worktrees_dir_for_repo_with_base(
                &validated_base,
                primary_root,
            ));
        }
        let default_dir = grein_core::paths::worktrees_dir_for_repo_with_base(
            &self.resolve_default_worktrees_base_dir(),
            primary_root,
        );
        if !dirs.contains(&default_dir) {
            dirs.push(default_dir);
        }
        dirs
    }
}

impl WorkspaceIsolationPort for GitWorktreeDriver {
    fn open_thread_worktree(
        &self,
        workspace_root: &Path,
        thread_id: &str,
        current_cwd: Option<&Path>,
    ) -> Result<PathBuf, WorkspaceError> {
        let tid = validate_thread_id(thread_id)?;
        let primary_root = match resolve_primary_repo_root(workspace_root) {
            Some(root) => root,
            None => {
                let repo = GitRepository::discover(workspace_root).map_err(|err| match err {
                    GitError::NotFound => WorkspaceError::GitError(format!(
                        "workspace {} is not inside a git repository",
                        workspace_root.display()
                    )),
                    GitError::CommandFailed(msg) => WorkspaceError::GitError(msg),
                })?;
                fs::canonicalize(repo.root()).unwrap_or_else(|_| repo.root().to_path_buf())
            }
        };

        let validated_base = self.resolve_validated_worktrees_base(&primary_root)?;
        let worktrees_base =
            grein_core::paths::worktrees_dir_for_repo_with_base(&validated_base, &primary_root);
        let canonical_wt_base =
            fs::canonicalize(&worktrees_base).unwrap_or_else(|_| worktrees_base.clone());

        if let Some(cur_path) = current_cwd.filter(|p| p.is_dir()) {
            if let Some(toplevel) = resolve_worktree_toplevel(cur_path) {
                if toplevel.starts_with(&canonical_wt_base) && toplevel.join(".git").exists() {
                    return Ok(toplevel);
                }
            }
        }

        let legacy_dir = worktrees_base.join(tid);
        if legacy_dir.is_dir() && legacy_dir.join(".git").exists() {
            return Ok(fs::canonicalize(&legacy_dir).unwrap_or(legacy_dir));
        }

        let allocator = WorktreeAllocator::with_worktrees_base(
            GitRepository::new(primary_root),
            worktrees_base,
        );
        let mut session = allocator.open_session_auto_named(ThreadId::from(tid))?;
        session.transition_to_isolated_worktree()?;
        let dir = session.working_directory().to_path_buf();
        Ok(fs::canonicalize(&dir).unwrap_or(dir))
    }

    fn list_worktrees(
        &self,
        search_paths: &[PathBuf],
        preferred_repo_hint: Option<&Path>,
    ) -> Vec<DiscoveredWorktree> {
        list_worktrees_across_paths_with_bases(search_paths, preferred_repo_hint, |root| {
            self.managed_worktrees_dirs_for_repo(root)
        })
    }

    fn diff_preview(&self, path: &Path, max_lines: usize) -> String {
        worktree_diff_preview(path, max_lines)
    }

    fn remove_worktree(
        &self,
        repo_root: &Path,
        target_path: &Path,
        force: bool,
        delete_branch: bool,
    ) -> Result<Option<String>, WorkspaceError> {
        let managed_dirs = resolve_primary_repo_root(repo_root)
            .map(|root| self.managed_worktrees_dirs_for_repo(&root))
            .unwrap_or_default();
        git_remove_worktree_with_bases(repo_root, target_path, force, delete_branch, &managed_dirs)
    }

    fn prune_worktrees(&self, repo_hint: &Path) -> Result<String, WorkspaceError> {
        git_prune_worktrees(repo_hint)
    }

    fn as_any(&self) -> Option<&dyn std::any::Any> {
        Some(self)
    }
}

#[async_trait]
impl WorktreePatchPort for GitWorktreeDriver {
    async fn create_worktree_at_ref(
        &self,
        primary_root: &Path,
        slug: &str,
        branch_name: &str,
        base_ref: Option<&str>,
    ) -> Result<AllocatedWorktree, WorkspaceError> {
        let driver = self.clone();
        let primary_root = primary_root.to_path_buf();
        let slug = slug.to_string();
        let branch_name = branch_name.to_string();
        let base_ref = base_ref.map(str::to_string);
        tokio::task::spawn_blocking(move || {
            let actual_primary =
                resolve_primary_repo_root(&primary_root).unwrap_or_else(|| primary_root.clone());
            let base_dir = driver.resolve_validated_worktrees_base(&actual_primary)?;
            crate::patch_apply::create_worktree_at_ref(
                &base_dir,
                &primary_root,
                &slug,
                &branch_name,
                base_ref.as_deref(),
            )
        })
        .await
        .map_err(|err| WorkspaceError::GitError(format!("create worktree task failed: {err}")))?
    }

    async fn compute_delta_from_base(
        &self,
        worktree_dir: &Path,
        base_ref: Option<&str>,
    ) -> Result<WorktreeDeltaStats, WorkspaceError> {
        let worktree_dir = worktree_dir.to_path_buf();
        let base_ref = base_ref.map(str::to_string);
        tokio::task::spawn_blocking(move || {
            crate::patch_apply::compute_delta_from_base(&worktree_dir, base_ref.as_deref())
        })
        .await
        .map_err(|err| WorkspaceError::GitError(format!("compute delta task failed: {err}")))?
    }

    async fn preview_apply_3way(
        &self,
        target_dir: &Path,
        base_ref: Option<&str>,
        racer_dir: &Path,
    ) -> Result<ApplyPreflightReport, WorkspaceError> {
        let target_dir = target_dir.to_path_buf();
        let base_ref = base_ref.map(str::to_string);
        let racer_dir = racer_dir.to_path_buf();
        tokio::task::spawn_blocking(move || {
            crate::patch_apply::preview_apply_3way(&target_dir, base_ref.as_deref(), &racer_dir)
        })
        .await
        .map_err(|err| WorkspaceError::GitError(format!("preview apply task failed: {err}")))?
    }

    async fn apply_winner_3way(
        &self,
        target_dir: &Path,
        base_ref: Option<&str>,
        racer_dir: &Path,
        allow_dirty_target: bool,
    ) -> Result<ApplyOutcome, WorkspaceError> {
        let target_dir = target_dir.to_path_buf();
        let base_ref = base_ref.map(str::to_string);
        let racer_dir = racer_dir.to_path_buf();
        tokio::task::spawn_blocking(move || {
            crate::patch_apply::apply_winner_3way(
                &target_dir,
                base_ref.as_deref(),
                &racer_dir,
                allow_dirty_target,
            )
        })
        .await
        .map_err(|err| WorkspaceError::GitError(format!("apply winner task failed: {err}")))?
    }
}

#[async_trait]
impl WorkspaceSnapshotPort for GitWorktreeDriver {
    async fn capture_snapshot(
        &self,
        worktree_dir: &Path,
        snapshot_id: &str,
    ) -> Result<CapturedSnapshot, WorkspaceError> {
        let dir = worktree_dir.to_path_buf();
        let id = snapshot_id.to_string();
        tokio::task::spawn_blocking(move || crate::snapshot_git::capture_git_snapshot(&dir, &id))
            .await
            .map_err(|err| {
                WorkspaceError::GitError(format!("snapshot capture task failed: {err}"))
            })?
    }

    async fn restore_snapshot_in_place(
        &self,
        worktree_dir: &Path,
        handle: &SnapshotHandle,
    ) -> Result<SnapshotRestoreStats, WorkspaceError> {
        let dir = worktree_dir.to_path_buf();
        let handle = handle.clone();
        tokio::task::spawn_blocking(move || {
            crate::snapshot_git::restore_git_snapshot_in_place(&dir, &handle)
        })
        .await
        .map_err(|err| WorkspaceError::GitError(format!("snapshot restore task failed: {err}")))?
    }

    async fn fork_worktree_from_snapshot(
        &self,
        primary_root: &Path,
        handle: &SnapshotHandle,
        slug: &str,
        branch_name: &str,
    ) -> Result<AllocatedWorktree, WorkspaceError> {
        let driver = self.clone();
        let primary_root = primary_root.to_path_buf();
        let handle = handle.clone();
        let slug = slug.to_string();
        let branch_name = branch_name.to_string();
        tokio::task::spawn_blocking(move || {
            let actual_primary =
                resolve_primary_repo_root(&primary_root).unwrap_or_else(|| primary_root.clone());
            let base_dir = driver.resolve_validated_worktrees_base(&actual_primary)?;
            crate::snapshot_git::fork_git_worktree_from_snapshot(
                &base_dir,
                &primary_root,
                &handle,
                &slug,
                &branch_name,
            )
        })
        .await
        .map_err(|err| WorkspaceError::GitError(format!("snapshot fork task failed: {err}")))?
    }

    async fn diff_snapshots(
        &self,
        worktree_dir: &Path,
        from: &SnapshotHandle,
        to: Option<&SnapshotHandle>,
        max_lines: usize,
    ) -> Result<SnapshotDiffOutput, WorkspaceError> {
        let dir = worktree_dir.to_path_buf();
        let from = from.clone();
        let to = to.cloned();
        tokio::task::spawn_blocking(move || {
            crate::snapshot_git::diff_git_snapshots(&dir, &from, to.as_ref(), max_lines)
        })
        .await
        .map_err(|err| WorkspaceError::GitError(format!("snapshot diff task failed: {err}")))?
    }

    async fn delete_snapshot(
        &self,
        primary_root: &Path,
        handle: &SnapshotHandle,
    ) -> Result<(), WorkspaceError> {
        let root = primary_root.to_path_buf();
        let handle = handle.clone();
        tokio::task::spawn_blocking(move || {
            crate::snapshot_git::delete_git_snapshot(&root, &handle)
        })
        .await
        .map_err(|err| WorkspaceError::GitError(format!("snapshot delete task failed: {err}")))?
    }

    async fn delete_snapshots_batch(
        &self,
        primary_root: &Path,
        handles: &[SnapshotHandle],
    ) -> Result<(), WorkspaceError> {
        let root = primary_root.to_path_buf();
        let handles = handles.to_vec();
        tokio::task::spawn_blocking(move || {
            crate::snapshot_git::delete_git_snapshots_batch(&root, &handles)
        })
        .await
        .map_err(|err| {
            WorkspaceError::GitError(format!("snapshot batch delete task failed: {err}"))
        })?
    }
}

/// CLI `git` implementation of [`GitInspectorPort`].
#[derive(Debug, Default, Clone, Copy)]
pub struct GitCliInspector;

impl GitCliInspector {
    pub fn new() -> Self {
        Self
    }
}

impl GitInspectorPort for GitCliInspector {
    fn resolve_primary_repo_root(&self, path: &Path) -> Option<PathBuf> {
        resolve_primary_repo_root(path)
    }

    fn resolve_worktree_toplevel(&self, path: &Path) -> Option<PathBuf> {
        resolve_worktree_toplevel(path)
    }

    fn inspect_git_status(&self, path: &Path) -> Option<RepoGitStatus> {
        inspect_git_status(path)
    }

    fn list_workspace_files(&self, root: &Path, max_entries: usize) -> Vec<String> {
        list_workspace_files(root, max_entries)
    }

    fn remote_org_repo(&self, path: &Path) -> Option<String> {
        inspect_git_remote_org_repo(path)
    }

    fn resolve_head_commit(&self, path: &Path) -> Option<String> {
        git_resolve_head_commit(path)
    }
}

#[cfg(test)]
mod tests {
    use super::GitWorktreeDriver;
    use crate::port::WorkspaceIsolationPort;
    use std::fs;
    use std::process::Command;
    use std::sync::Arc;
    use tempfile::TempDir;

    #[test]
    fn env_lookup_seam_isolates_worktree_base_without_mutating_process_env() {
        let temp = TempDir::new().expect("tempdir");
        let repo = temp.path().join("repo");
        let data_dir = temp.path().join("custom-data");
        fs::create_dir_all(&repo).expect("mkdir repo");
        for args in [
            &["init"][..],
            &["config", "user.name", "Test"][..],
            &["config", "user.email", "test@example.com"][..],
        ] {
            let status = Command::new("git")
                .args(args)
                .current_dir(&repo)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_SYSTEM", "/dev/null")
                .status()
                .expect("git");
            assert!(status.success());
        }
        fs::write(repo.join("README.md"), "hello\n").expect("write");
        for args in [&["add", "."][..], &["commit", "-m", "init"][..]] {
            let status = Command::new("git")
                .args(args)
                .current_dir(&repo)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_SYSTEM", "/dev/null")
                .status()
                .expect("git");
            assert!(status.success());
        }

        let data_str = data_dir.to_string_lossy().into_owned();
        let driver = GitWorktreeDriver::with_env_lookup(Arc::new(move |key| match key {
            "GREIN_DATA_DIR" => Some(data_str.clone()),
            _ => None,
        }));

        let wt = driver
            .open_thread_worktree(&repo, "t-env-seam", None)
            .expect("open worktree");
        let canon_data = fs::canonicalize(&data_dir).unwrap_or(data_dir);
        assert!(wt.starts_with(canon_data.join("worktrees")));
    }
}
