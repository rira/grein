use std::collections::HashSet;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use async_trait::async_trait;

use crate::allocator::WorkspaceError;
use crate::driver::{GitWorktreeDriver, ShadowCopyIsolator};
use crate::port::{
    AllocatedWorktree, ApplyOutcome, ApplyPreflightReport, CapturedSnapshot, SnapshotDiffOutput,
    SnapshotHandle, SnapshotRestoreStats, WorkspaceIsolationPort, WorkspaceSnapshotPort,
    WorktreeDeltaStats, WorktreePatchPort,
};
use crate::shadow::detect_git_environment;
use crate::worktrees::{resolve_primary_repo_root, worktree_sort_key, DiscoveredWorktree};

/// Hybrid [`WorkspaceIsolationPort`] and [`WorktreePatchPort`] router that dispatches
/// git repositories to a git collaborator (default [`GitWorktreeDriver`]) and non-git
/// directories to a shadow collaborator (default [`ShadowCopyIsolator`]).
#[derive(Clone)]
pub struct RoutingWorkspaceIsolator {
    git: Arc<dyn WorkspaceIsolationPort>,
    shadow: Arc<dyn WorkspaceIsolationPort>,
    git_patch: Arc<dyn WorktreePatchPort>,
    shadow_patch: Arc<dyn WorktreePatchPort>,
    git_snapshot: Arc<dyn WorkspaceSnapshotPort>,
    shadow_snapshot: Arc<dyn WorkspaceSnapshotPort>,
    shadow_concrete: Option<ShadowCopyIsolator>,
}

impl fmt::Debug for RoutingWorkspaceIsolator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RoutingWorkspaceIsolator")
            .finish_non_exhaustive()
    }
}

impl Default for RoutingWorkspaceIsolator {
    fn default() -> Self {
        Self::new()
    }
}

impl RoutingWorkspaceIsolator {
    pub fn new() -> Self {
        Self::with_drivers(
            Arc::new(GitWorktreeDriver::new()),
            Arc::new(ShadowCopyIsolator::new()),
        )
    }

    pub fn with_drivers<G, S>(git: Arc<G>, shadow: Arc<S>) -> Self
    where
        G: WorkspaceIsolationPort + WorktreePatchPort + WorkspaceSnapshotPort + 'static,
        S: WorkspaceIsolationPort + WorktreePatchPort + WorkspaceSnapshotPort + 'static,
    {
        let shadow_concrete = (shadow.as_ref() as &dyn std::any::Any)
            .downcast_ref::<ShadowCopyIsolator>()
            .cloned();
        Self {
            git: git.clone(),
            shadow: shadow.clone(),
            git_patch: git.clone(),
            shadow_patch: shadow.clone(),
            git_snapshot: git,
            shadow_snapshot: shadow,
            shadow_concrete,
        }
    }

    pub fn with_collaborators(
        git: Arc<dyn WorkspaceIsolationPort>,
        shadow: Arc<dyn WorkspaceIsolationPort>,
    ) -> Self {
        let git_driver_arc = git
            .as_any()
            .and_then(|a| a.downcast_ref::<GitWorktreeDriver>())
            .map(|g| Arc::new(g.clone()));
        let shadow_concrete = shadow
            .as_any()
            .and_then(|a| a.downcast_ref::<ShadowCopyIsolator>())
            .cloned();
        let shadow_driver_arc = shadow_concrete.as_ref().map(|s| Arc::new(s.clone()));
        let git_patch: Arc<dyn WorktreePatchPort> = git_driver_arc
            .as_ref()
            .map(|g| Arc::clone(g) as Arc<dyn WorktreePatchPort>)
            .unwrap_or_else(|| Arc::new(GitWorktreeDriver::new()));
        let git_snapshot: Arc<dyn WorkspaceSnapshotPort> = git_driver_arc
            .map(|g| g as Arc<dyn WorkspaceSnapshotPort>)
            .unwrap_or_else(|| Arc::new(GitWorktreeDriver::new()));
        let shadow_patch: Arc<dyn WorktreePatchPort> = shadow_driver_arc
            .as_ref()
            .map(|s| Arc::clone(s) as Arc<dyn WorktreePatchPort>)
            .unwrap_or_else(|| Arc::new(ShadowCopyIsolator::new()));
        let shadow_snapshot: Arc<dyn WorkspaceSnapshotPort> = shadow_driver_arc
            .map(|s| s as Arc<dyn WorkspaceSnapshotPort>)
            .unwrap_or_else(|| Arc::new(ShadowCopyIsolator::new()));
        Self {
            git,
            shadow,
            git_patch,
            shadow_patch,
            git_snapshot,
            shadow_snapshot,
            shadow_concrete,
        }
    }

    pub fn with_patch_collaborators(
        git: Arc<dyn WorkspaceIsolationPort>,
        shadow: Arc<dyn WorkspaceIsolationPort>,
        git_patch: Arc<dyn WorktreePatchPort>,
        shadow_patch: Arc<dyn WorktreePatchPort>,
    ) -> Self {
        let git_snapshot: Arc<dyn WorkspaceSnapshotPort> = git
            .as_any()
            .and_then(|a| a.downcast_ref::<GitWorktreeDriver>())
            .map(|g| Arc::new(g.clone()) as Arc<dyn WorkspaceSnapshotPort>)
            .unwrap_or_else(|| Arc::new(GitWorktreeDriver::new()));
        let shadow_snapshot: Arc<dyn WorkspaceSnapshotPort> = shadow
            .as_any()
            .and_then(|a| a.downcast_ref::<ShadowCopyIsolator>())
            .map(|s| Arc::new(s.clone()) as Arc<dyn WorkspaceSnapshotPort>)
            .unwrap_or_else(|| Arc::new(ShadowCopyIsolator::new()));
        Self {
            git,
            shadow,
            git_patch,
            shadow_patch,
            git_snapshot,
            shadow_snapshot,
            shadow_concrete: None,
        }
    }

    pub fn with_snapshots_base_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        let dir = dir.into();
        if let Some(base_shadow) = self.shadow_concrete.take() {
            let updated = Arc::new(base_shadow.with_snapshots_base_dir(dir));
            self.shadow_concrete = Some((*updated).clone());
            self.shadow = updated.clone();
            self.shadow_patch = updated.clone();
            self.shadow_snapshot = updated;
        } else if let Some(existing_shadow_snap) = self
            .shadow_snapshot
            .as_any()
            .and_then(|a| a.downcast_ref::<ShadowCopyIsolator>())
        {
            self.shadow_snapshot =
                Arc::new(existing_shadow_snap.clone().with_snapshots_base_dir(dir));
        } else {
            self.shadow_snapshot = Arc::new(ShadowCopyIsolator::new().with_snapshots_base_dir(dir));
        }
        self
    }

    fn is_shadow_workspace(path: &Path) -> bool {
        ShadowCopyIsolator::resolve_shadow_pair(path).is_some()
    }

    fn is_git_workspace(path: &Path) -> bool {
        if !path.is_dir() || Self::is_shadow_workspace(path) {
            return false;
        }
        detect_git_environment(path)
    }

    async fn is_git_workspace_async(path: &Path) -> Result<bool, WorkspaceError> {
        let path = path.to_path_buf();
        tokio::task::spawn_blocking(move || Self::is_git_workspace(&path))
            .await
            .map_err(|err| {
                WorkspaceError::GitError(format!("workspace detection task failed: {err}"))
            })
    }
}

impl WorkspaceIsolationPort for RoutingWorkspaceIsolator {
    fn open_thread_worktree(
        &self,
        workspace_root: &Path,
        thread_id: &str,
        current_cwd: Option<&Path>,
    ) -> Result<PathBuf, WorkspaceError> {
        if Self::is_git_workspace(workspace_root) {
            self.git
                .open_thread_worktree(workspace_root, thread_id, current_cwd)
        } else {
            self.shadow
                .open_thread_worktree(workspace_root, thread_id, current_cwd)
        }
    }

    fn list_worktrees(
        &self,
        search_paths: &[PathBuf],
        preferred_repo_hint: Option<&Path>,
    ) -> Vec<DiscoveredWorktree> {
        let mut git_paths = Vec::new();
        let mut non_git_paths = Vec::new();
        for path in search_paths {
            if Self::is_git_workspace(path) {
                git_paths.push(path.clone());
            } else if path.is_dir() {
                non_git_paths.push(path.clone());
            }
        }

        let (git_hint, shadow_hint, preferred_root) = match preferred_repo_hint {
            Some(hint) if Self::is_git_workspace(hint) => {
                (Some(hint), None, resolve_primary_repo_root(hint))
            }
            Some(hint) => (
                None,
                Some(hint),
                ShadowCopyIsolator::resolve_primary_dir(hint),
            ),
            None => (None, None, None),
        };

        let mut merged = Vec::new();
        if !git_paths.is_empty() || git_hint.is_some() {
            merged.extend(self.git.list_worktrees(&git_paths, git_hint));
        }
        if !non_git_paths.is_empty() || shadow_hint.is_some() {
            merged.extend(self.shadow.list_worktrees(&non_git_paths, shadow_hint));
        }

        let mut seen_paths = HashSet::with_capacity(merged.len());
        merged.retain(|wt| {
            let canon = fs::canonicalize(&wt.path).unwrap_or_else(|_| wt.path.clone());
            seen_paths.insert(canon)
        });

        merged.sort_by(|a, b| {
            worktree_sort_key(a, preferred_root.as_deref())
                .cmp(&worktree_sort_key(b, preferred_root.as_deref()))
        });

        merged
    }

    fn diff_preview(&self, path: &Path, max_lines: usize) -> String {
        if Self::is_git_workspace(path) {
            self.git.diff_preview(path, max_lines)
        } else {
            self.shadow.diff_preview(path, max_lines)
        }
    }

    fn remove_worktree(
        &self,
        repo_root: &Path,
        target_path: &Path,
        force: bool,
        delete_branch: bool,
    ) -> Result<Option<String>, WorkspaceError> {
        if !Self::is_shadow_workspace(target_path) && Self::is_git_workspace(repo_root) {
            self.git
                .remove_worktree(repo_root, target_path, force, delete_branch)
        } else {
            self.shadow
                .remove_worktree(repo_root, target_path, force, delete_branch)
        }
    }

    fn prune_worktrees(&self, repo_hint: &Path) -> Result<String, WorkspaceError> {
        if Self::is_git_workspace(repo_hint) {
            self.git.prune_worktrees(repo_hint)
        } else {
            self.shadow.prune_worktrees(repo_hint)
        }
    }
}

#[async_trait]
impl WorktreePatchPort for RoutingWorkspaceIsolator {
    async fn create_worktree_at_ref(
        &self,
        primary_root: &Path,
        slug: &str,
        branch_name: &str,
        base_ref: Option<&str>,
    ) -> Result<AllocatedWorktree, WorkspaceError> {
        if Self::is_git_workspace_async(primary_root).await? {
            self.git_patch
                .create_worktree_at_ref(primary_root, slug, branch_name, base_ref)
                .await
        } else {
            self.shadow_patch
                .create_worktree_at_ref(primary_root, slug, branch_name, base_ref)
                .await
        }
    }

    async fn compute_delta_from_base(
        &self,
        worktree_dir: &Path,
        base_ref: Option<&str>,
    ) -> Result<WorktreeDeltaStats, WorkspaceError> {
        if Self::is_git_workspace_async(worktree_dir).await? {
            self.git_patch
                .compute_delta_from_base(worktree_dir, base_ref)
                .await
        } else {
            self.shadow_patch
                .compute_delta_from_base(worktree_dir, base_ref)
                .await
        }
    }

    async fn preview_apply_3way(
        &self,
        target_dir: &Path,
        base_ref: Option<&str>,
        racer_dir: &Path,
    ) -> Result<ApplyPreflightReport, WorkspaceError> {
        if Self::is_git_workspace_async(target_dir).await? {
            self.git_patch
                .preview_apply_3way(target_dir, base_ref, racer_dir)
                .await
        } else {
            self.shadow_patch
                .preview_apply_3way(target_dir, base_ref, racer_dir)
                .await
        }
    }

    async fn apply_winner_3way(
        &self,
        target_dir: &Path,
        base_ref: Option<&str>,
        racer_dir: &Path,
        allow_dirty_target: bool,
    ) -> Result<ApplyOutcome, WorkspaceError> {
        if Self::is_git_workspace_async(target_dir).await? {
            self.git_patch
                .apply_winner_3way(target_dir, base_ref, racer_dir, allow_dirty_target)
                .await
        } else {
            self.shadow_patch
                .apply_winner_3way(target_dir, base_ref, racer_dir, allow_dirty_target)
                .await
        }
    }
}

#[async_trait]
impl WorkspaceSnapshotPort for RoutingWorkspaceIsolator {
    async fn capture_snapshot(
        &self,
        worktree_dir: &Path,
        snapshot_id: &str,
    ) -> Result<CapturedSnapshot, WorkspaceError> {
        if Self::is_git_workspace_async(worktree_dir).await? {
            self.git_snapshot
                .capture_snapshot(worktree_dir, snapshot_id)
                .await
        } else {
            self.shadow_snapshot
                .capture_snapshot(worktree_dir, snapshot_id)
                .await
        }
    }

    async fn capture_snapshot_cancellable(
        &self,
        worktree_dir: &Path,
        snapshot_id: &str,
        cancel: Arc<AtomicBool>,
    ) -> Result<CapturedSnapshot, WorkspaceError> {
        if Self::is_git_workspace_async(worktree_dir).await? {
            self.git_snapshot
                .capture_snapshot_cancellable(worktree_dir, snapshot_id, cancel)
                .await
        } else {
            self.shadow_snapshot
                .capture_snapshot_cancellable(worktree_dir, snapshot_id, cancel)
                .await
        }
    }

    async fn restore_snapshot_in_place(
        &self,
        worktree_dir: &Path,
        handle: &SnapshotHandle,
    ) -> Result<SnapshotRestoreStats, WorkspaceError> {
        if handle.backend_is_git {
            self.git_snapshot
                .restore_snapshot_in_place(worktree_dir, handle)
                .await
        } else {
            self.shadow_snapshot
                .restore_snapshot_in_place(worktree_dir, handle)
                .await
        }
    }

    async fn fork_worktree_from_snapshot(
        &self,
        primary_root: &Path,
        handle: &SnapshotHandle,
        slug: &str,
        branch_name: &str,
    ) -> Result<AllocatedWorktree, WorkspaceError> {
        if handle.backend_is_git {
            self.git_snapshot
                .fork_worktree_from_snapshot(primary_root, handle, slug, branch_name)
                .await
        } else {
            self.shadow_snapshot
                .fork_worktree_from_snapshot(primary_root, handle, slug, branch_name)
                .await
        }
    }

    async fn diff_snapshots(
        &self,
        worktree_dir: &Path,
        from: &SnapshotHandle,
        to: Option<&SnapshotHandle>,
        max_lines: usize,
    ) -> Result<SnapshotDiffOutput, WorkspaceError> {
        if let Some(target) = to {
            if target.backend_is_git != from.backend_is_git {
                return Err(WorkspaceError::GitError(
                    "Cannot diff snapshots from different backends".to_string(),
                ));
            }
        }
        if from.backend_is_git {
            self.git_snapshot
                .diff_snapshots(worktree_dir, from, to, max_lines)
                .await
        } else {
            self.shadow_snapshot
                .diff_snapshots(worktree_dir, from, to, max_lines)
                .await
        }
    }

    async fn delete_snapshot(
        &self,
        primary_root: &Path,
        handle: &SnapshotHandle,
    ) -> Result<(), WorkspaceError> {
        if handle.backend_is_git {
            self.git_snapshot
                .delete_snapshot(primary_root, handle)
                .await
        } else {
            self.shadow_snapshot
                .delete_snapshot(primary_root, handle)
                .await
        }
    }

    async fn delete_snapshots_batch(
        &self,
        primary_root: &Path,
        handles: &[SnapshotHandle],
    ) -> Result<(), WorkspaceError> {
        let mut git_handles = Vec::new();
        let mut shadow_handles = Vec::new();
        for handle in handles {
            if handle.backend_is_git {
                git_handles.push(handle.clone());
            } else {
                shadow_handles.push(handle.clone());
            }
        }
        if !git_handles.is_empty() {
            self.git_snapshot
                .delete_snapshots_batch(primary_root, &git_handles)
                .await?;
        }
        if !shadow_handles.is_empty() {
            self.shadow_snapshot
                .delete_snapshots_batch(primary_root, &shadow_handles)
                .await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::RoutingWorkspaceIsolator;
    use crate::allocator::WorkspaceError;
    use crate::driver::{GitWorktreeDriver, ShadowCopyIsolator};
    use crate::port::WorkspaceIsolationPort;
    use crate::shadow::{ShadowSnapshot, SHADOW_META_FILE};
    use crate::worktrees::DiscoveredWorktree;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::{Arc, Mutex};
    use tempfile::{tempdir, TempDir};

    fn make_routing_isolator(data_dir: &Path, cache_dir: &Path) -> RoutingWorkspaceIsolator {
        let git_driver = Arc::new(GitWorktreeDriver::with_worktrees_base(
            data_dir.join("worktrees"),
        ));
        let shadow_driver = Arc::new(ShadowCopyIsolator::with_shadow_base(
            cache_dir.join("shadow"),
        ));
        RoutingWorkspaceIsolator::with_collaborators(git_driver, shadow_driver)
    }

    fn init_git_repo(parent: &Path, name: &str) -> PathBuf {
        let root = parent.join(name);
        fs::create_dir_all(&root).expect("create repo dir");
        let run = |args: &[&str]| {
            let status = Command::new("git")
                .args(args)
                .current_dir(&root)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_SYSTEM", "/dev/null")
                .status()
                .expect("run git");
            assert!(status.success(), "git {args:?} failed");
        };
        run(&["init"]);
        run(&["config", "user.name", "Test"]);
        run(&["config", "user.email", "test@example.com"]);
        fs::write(root.join("README.md"), "# Git Repo\n").expect("write readme");
        run(&["add", "."]);
        run(&["commit", "-m", "initial"]);
        fs::canonicalize(&root).expect("canon git repo")
    }

    fn init_non_git_dir(parent: &Path, name: &str) -> PathBuf {
        let root = parent.join(name);
        fs::create_dir_all(&root).expect("create non-git dir");
        fs::write(root.join("notes.txt"), "initial notes\n").expect("write notes");
        fs::canonicalize(&root).expect("canon non-git dir")
    }

    #[test]
    fn routes_open_diff_remove_and_prune_for_git_and_non_git_simultaneously() {
        let temp = TempDir::new().expect("tempdir");
        let xdg_data = tempdir().expect("xdg data");
        let xdg_cache = tempdir().expect("xdg cache");

        let git_root = init_git_repo(temp.path(), "alpha-git");
        let non_git_root = init_non_git_dir(temp.path(), "beta-plain");

        let isolator: Arc<dyn WorkspaceIsolationPort> =
            Arc::new(make_routing_isolator(xdg_data.path(), xdg_cache.path()));

        let git_wt = isolator
            .open_thread_worktree(&git_root, "thread-git-1", None)
            .expect("open git worktree");
        assert!(git_wt.is_dir());
        assert!(git_wt.join(".git").exists(), "git worktree must have .git");
        let expected_wt_base = grein_core::paths::worktrees_dir_for_repo_with_base(
            &xdg_data.path().join("worktrees"),
            &git_root,
        );
        let expected_wt_base = fs::canonicalize(&expected_wt_base).unwrap_or(expected_wt_base);
        assert!(git_wt.starts_with(&expected_wt_base));

        let shadow_dir = isolator
            .open_thread_worktree(&non_git_root, "thread-shadow-1", None)
            .expect("open shadow copy");
        assert!(shadow_dir.is_dir());
        assert!(!shadow_dir.join(".git").exists());
        let expected_shadow_base = grein_core::paths::shadow_dir_for_workspace_with_base(
            &xdg_cache.path().join("shadow"),
            &non_git_root,
        );
        let expected_shadow_base_canon =
            fs::canonicalize(&expected_shadow_base).unwrap_or(expected_shadow_base.clone());
        assert!(shadow_dir.starts_with(&expected_shadow_base_canon));
        assert!(expected_shadow_base.join(SHADOW_META_FILE).is_file());

        // Idempotent re-open from inside each isolated workspace.
        assert_eq!(
            isolator
                .open_thread_worktree(&git_root, "thread-git-1", Some(&git_wt))
                .expect("reopen git worktree"),
            git_wt
        );
        assert_eq!(
            isolator
                .open_thread_worktree(&non_git_root, "thread-shadow-1", Some(&shadow_dir))
                .expect("reopen shadow copy"),
            shadow_dir
        );

        // Diff previews route cleanly per workspace type.
        fs::write(git_wt.join("README.md"), "# Modified Git\n").expect("modify git file");
        let git_diff = isolator.diff_preview(&git_wt, 50);
        assert!(git_diff.contains("Modified Git"), "git diff:\n{git_diff}");

        fs::write(shadow_dir.join("notes.txt"), "modified notes\n").expect("modify shadow file");
        let shadow_diff = isolator.diff_preview(&shadow_dir, 50);
        assert!(
            shadow_diff.contains("-initial notes") && shadow_diff.contains("+modified notes"),
            "shadow diff:\n{shadow_diff}"
        );

        // Non-forced remove fails while dirty for both types.
        assert!(isolator
            .remove_worktree(&git_root, &git_wt, false, true)
            .is_err());
        assert!(isolator
            .remove_worktree(&non_git_root, &shadow_dir, false, false)
            .is_err());

        // Forced remove cleans up both types.
        isolator
            .remove_worktree(&git_root, &git_wt, true, true)
            .expect("force remove git worktree");
        assert!(!git_wt.exists());

        isolator
            .remove_worktree(&non_git_root, &shadow_dir, true, false)
            .expect("force remove shadow copy");
        assert!(!shadow_dir.exists());

        // Prune routes cleanly for both without failing on non-git root.
        let git_prune = isolator
            .prune_worktrees(&git_root)
            .expect("prune git worktrees");
        assert!(!git_prune.is_empty());

        let shadow_prune = isolator
            .prune_worktrees(&non_git_root)
            .expect("prune shadow worktrees");
        assert!(shadow_prune.contains("clean"));
        assert!(!expected_shadow_base.exists());
    }

    #[test]
    fn list_worktrees_merges_deduplicates_and_sorts_mixed_git_and_non_git_roots() {
        let temp = TempDir::new().expect("tempdir");
        let xdg_data = tempdir().expect("xdg data");
        let xdg_cache = tempdir().expect("xdg cache");

        let git_root = init_git_repo(temp.path(), "alpha-repo");
        let non_git_root = init_non_git_dir(temp.path(), "zeta-dir");

        let isolator = make_routing_isolator(xdg_data.path(), xdg_cache.path());
        let git_wt = isolator
            .open_thread_worktree(&git_root, "t-git", None)
            .expect("open git worktree");
        let shadow_dir = isolator
            .open_thread_worktree(&non_git_root, "t-shadow", None)
            .expect("open shadow copy");

        let search_paths = vec![
            git_root.clone(),
            git_wt.clone(),
            non_git_root.clone(),
            shadow_dir.clone(),
        ];

        let prefer_non_git = isolator.list_worktrees(&search_paths, Some(&non_git_root));
        assert_eq!(prefer_non_git.len(), 4, "got: {prefer_non_git:#?}");
        assert_eq!(prefer_non_git[0].path, non_git_root);
        assert!(prefer_non_git[0].is_primary);
        assert_eq!(prefer_non_git[1].path, shadow_dir);
        assert!(!prefer_non_git[1].is_primary);
        assert!(prefer_non_git[1].is_grein_managed);
        assert_eq!(prefer_non_git[2].path, git_root);
        assert!(prefer_non_git[2].is_primary);
        assert_eq!(prefer_non_git[3].path, git_wt);
        assert!(!prefer_non_git[3].is_primary);

        let prefer_git = isolator.list_worktrees(&search_paths, Some(&git_root));
        assert_eq!(prefer_git.len(), 4, "got: {prefer_git:#?}");
        assert_eq!(prefer_git[0].path, git_root);
        assert_eq!(prefer_git[1].path, git_wt);
        assert_eq!(prefer_git[2].path, non_git_root);
        assert_eq!(prefer_git[3].path, shadow_dir);

        let no_hint = isolator.list_worktrees(&search_paths, None);
        assert_eq!(no_hint.len(), 4);
        assert_eq!(no_hint[0].repo_root, git_root);
        assert_eq!(no_hint[2].repo_root, non_git_root);
    }

    #[test]
    fn routes_nested_cache_shadow_inside_git_repo_and_handles_missing_paths() {
        let temp = TempDir::new().expect("tempdir");
        let git_parent = init_git_repo(temp.path(), "outer-repo");
        let nested_cache = git_parent.join(".cache/grein");
        fs::create_dir_all(&nested_cache).expect("create nested cache");
        let xdg_data = tempdir().expect("xdg data");

        let non_git_root = init_non_git_dir(temp.path(), "plain-workspace");
        let isolator = make_routing_isolator(xdg_data.path(), &nested_cache);

        let shadow_dir = isolator
            .open_thread_worktree(&non_git_root, "t-nested", None)
            .expect("open nested shadow");
        assert!(shadow_dir.starts_with(fs::canonicalize(&nested_cache).unwrap_or(nested_cache)));

        fs::write(shadow_dir.join("notes.txt"), "edited in nested shadow\n").expect("edit");
        let diff = isolator.diff_preview(&shadow_dir, 50);
        assert!(
            diff.contains("-initial notes") && diff.contains("+edited in nested shadow"),
            "nested shadow must route to ShadowCopyIsolator, got:\n{diff}"
        );

        let listed = isolator.list_worktrees(std::slice::from_ref(&shadow_dir), None);
        assert_eq!(listed.len(), 2);
        assert!(listed
            .iter()
            .any(|w| w.path == non_git_root && w.is_primary));
        assert!(listed
            .iter()
            .any(|w| w.path == shadow_dir && w.is_grein_managed && w.dirty_count == 1));

        let snapshot = ShadowSnapshot::create_in_base(
            &non_git_root,
            shadow_dir.parent().expect("shadow parent"),
            "t-merge",
        )
        .expect("create mergeable shadow");
        fs::write(snapshot.shadow_path().join("notes.txt"), "merged\n").expect("edit merge shadow");
        snapshot.merge_back().expect("merge back");
        assert_eq!(
            fs::read_to_string(non_git_root.join("notes.txt")).expect("read merged"),
            "merged\n"
        );

        let missing = temp.path().join("does-not-exist");
        assert!(isolator
            .open_thread_worktree(&missing, "t-missing", None)
            .is_err());
        assert_eq!(
            isolator.diff_preview(&missing, 20),
            "Worktree directory not found\n"
        );
        assert!(isolator.prune_worktrees(&missing).is_err());
    }

    #[test]
    fn routing_isolator_accepts_injected_collaborators() {
        #[derive(Default)]
        struct RecordingIsolator {
            calls: Mutex<Vec<String>>,
        }

        impl WorkspaceIsolationPort for RecordingIsolator {
            fn open_thread_worktree(
                &self,
                workspace_root: &Path,
                thread_id: &str,
                _current_cwd: Option<&Path>,
            ) -> Result<PathBuf, WorkspaceError> {
                self.calls.lock().unwrap().push(format!(
                    "open:{}:{}",
                    workspace_root.display(),
                    thread_id
                ));
                Ok(workspace_root.join(thread_id))
            }

            fn list_worktrees(
                &self,
                _search_paths: &[PathBuf],
                _preferred_repo_hint: Option<&Path>,
            ) -> Vec<DiscoveredWorktree> {
                self.calls.lock().unwrap().push("list".to_string());
                Vec::new()
            }

            fn diff_preview(&self, _path: &Path, _max_lines: usize) -> String {
                self.calls.lock().unwrap().push("diff".to_string());
                "stub-diff".to_string()
            }

            fn remove_worktree(
                &self,
                _repo_root: &Path,
                _target_path: &Path,
                _force: bool,
                _delete_branch: bool,
            ) -> Result<Option<String>, WorkspaceError> {
                self.calls.lock().unwrap().push("remove".to_string());
                Ok(None)
            }

            fn prune_worktrees(&self, _repo_hint: &Path) -> Result<String, WorkspaceError> {
                self.calls.lock().unwrap().push("prune".to_string());
                Ok("stub-prune".to_string())
            }
        }

        let temp = TempDir::new().expect("tempdir");
        let git_root = init_git_repo(temp.path(), "git-ws");
        let plain_root = init_non_git_dir(temp.path(), "plain-ws");

        let git_stub = Arc::new(RecordingIsolator::default());
        let shadow_stub = Arc::new(RecordingIsolator::default());
        let isolator =
            RoutingWorkspaceIsolator::with_collaborators(git_stub.clone(), shadow_stub.clone());

        let _ = isolator
            .open_thread_worktree(&git_root, "t1", None)
            .expect("open git");
        let _ = isolator
            .open_thread_worktree(&plain_root, "t2", None)
            .expect("open plain");
        assert_eq!(isolator.diff_preview(&git_root, 10), "stub-diff");
        assert_eq!(isolator.diff_preview(&plain_root, 10), "stub-diff");
        assert_eq!(
            isolator.prune_worktrees(&git_root).expect("prune git"),
            "stub-prune"
        );
        assert_eq!(
            isolator.prune_worktrees(&plain_root).expect("prune plain"),
            "stub-prune"
        );

        assert_eq!(git_stub.calls.lock().unwrap().len(), 3);
        assert_eq!(shadow_stub.calls.lock().unwrap().len(), 3);
    }

    #[tokio::test]
    async fn with_collaborators_wires_patch_and_snapshot_to_injected_bases() {
        use crate::port::{WorkspaceSnapshotPort, WorktreePatchPort};

        let temp = TempDir::new().expect("tempdir");
        let worktrees_base = temp.path().join("custom-worktrees");
        let shadow_base = temp.path().join("custom-shadow");
        let git_root = init_git_repo(temp.path(), "git-collab");
        let plain_root = init_non_git_dir(temp.path(), "plain-collab");

        let git_driver = Arc::new(GitWorktreeDriver::with_worktrees_base(&worktrees_base));
        let shadow_driver = Arc::new(ShadowCopyIsolator::with_shadow_base(&shadow_base));
        let router = RoutingWorkspaceIsolator::with_collaborators(git_driver, shadow_driver);

        let git_wt = router
            .create_worktree_at_ref(&git_root, "wt-collab", "branch-collab", None)
            .await
            .expect("create git worktree via with_collaborators");
        let wt_canon = fs::canonicalize(&worktrees_base).unwrap_or(worktrees_base);
        assert!(git_wt.path.starts_with(&wt_canon));

        let shadow_wt = router
            .create_worktree_at_ref(&plain_root, "sh-collab", "ignored", None)
            .await
            .expect("create shadow worktree via with_collaborators");
        let sh_canon = fs::canonicalize(&shadow_base).unwrap_or(shadow_base);
        assert!(shadow_wt.path.starts_with(&sh_canon));

        let snap = router
            .capture_snapshot(&plain_root, "sh-collab-snap")
            .await
            .expect("capture shadow snapshot via with_collaborators");
        let expected_snaps = sh_canon.with_file_name("snapshots");
        assert!(snap
            .handle
            .shadow_path
            .as_deref()
            .is_some_and(|p| p.starts_with(&expected_snaps)));
    }
}
