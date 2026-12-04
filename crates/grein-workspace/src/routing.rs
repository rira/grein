use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use crate::allocator::WorkspaceError;
use crate::port::{GitWorktreeDriver, ShadowCopyIsolator, WorkspaceIsolationPort};
use crate::shadow::detect_git_environment;
use crate::worktrees::{resolve_primary_repo_root, worktree_sort_key, DiscoveredWorktree};

/// Hybrid [`WorkspaceIsolationPort`] router that dispatches git repositories to
/// [`GitWorktreeDriver`] and non-git directories to [`ShadowCopyIsolator`].
#[derive(Debug, Default, Clone, Copy)]
pub struct RoutingWorkspaceIsolator {
    git: GitWorktreeDriver,
    shadow: ShadowCopyIsolator,
}

impl RoutingWorkspaceIsolator {
    pub fn new() -> Self {
        Self::default()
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
            Some(hint) => (None, Some(hint), ShadowCopyIsolator::resolve_primary_dir(hint)),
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

#[cfg(test)]
mod tests {
    use super::RoutingWorkspaceIsolator;
    use crate::port::WorkspaceIsolationPort;
    use crate::shadow::{ShadowSnapshot, SHADOW_META_FILE};
    use std::fs;
    use std::path::Path;
    use std::process::Command;
    use std::sync::{Arc, Mutex, MutexGuard};
    use tempfile::{tempdir, TempDir};

    static ENV_MUTEX: Mutex<()> = Mutex::new(());

    struct EnvPairGuard {
        prev_data: Option<std::ffi::OsString>,
        prev_cache: Option<std::ffi::OsString>,
        _lock: MutexGuard<'static, ()>,
    }

    impl EnvPairGuard {
        fn set(data_dir: &Path, cache_dir: &Path) -> Self {
            let lock = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
            let prev_data = std::env::var_os("GREIN_DATA_DIR");
            let prev_cache = std::env::var_os("GREIN_CACHE_DIR");
            std::env::set_var("GREIN_DATA_DIR", data_dir);
            std::env::set_var("GREIN_CACHE_DIR", cache_dir);
            Self {
                prev_data,
                prev_cache,
                _lock: lock,
            }
        }
    }

    impl Drop for EnvPairGuard {
        fn drop(&mut self) {
            match self.prev_data.take() {
                Some(v) => std::env::set_var("GREIN_DATA_DIR", v),
                None => std::env::remove_var("GREIN_DATA_DIR"),
            }
            match self.prev_cache.take() {
                Some(v) => std::env::set_var("GREIN_CACHE_DIR", v),
                None => std::env::remove_var("GREIN_CACHE_DIR"),
            }
        }
    }

    fn init_git_repo(parent: &Path, name: &str) -> std::path::PathBuf {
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

    fn init_non_git_dir(parent: &Path, name: &str) -> std::path::PathBuf {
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
        let _env = EnvPairGuard::set(xdg_data.path(), xdg_cache.path());

        let git_root = init_git_repo(temp.path(), "alpha-git");
        let non_git_root = init_non_git_dir(temp.path(), "beta-plain");

        let isolator: Arc<dyn WorkspaceIsolationPort> = Arc::new(RoutingWorkspaceIsolator::new());

        let git_wt = isolator
            .open_thread_worktree(&git_root, "thread-git-1", None)
            .expect("open git worktree");
        assert!(git_wt.is_dir());
        assert!(git_wt.join(".git").exists(), "git worktree must have .git");
        let expected_wt_base = grein_core::paths::worktrees_dir_for_repo(&git_root);
        let expected_wt_base = fs::canonicalize(&expected_wt_base).unwrap_or(expected_wt_base);
        assert!(git_wt.starts_with(&expected_wt_base));

        let shadow_dir = isolator
            .open_thread_worktree(&non_git_root, "thread-shadow-1", None)
            .expect("open shadow copy");
        assert!(shadow_dir.is_dir());
        assert!(!shadow_dir.join(".git").exists());
        let expected_shadow_base = grein_core::paths::shadow_dir_for_workspace(&non_git_root);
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
        let _env = EnvPairGuard::set(xdg_data.path(), xdg_cache.path());

        let git_root = init_git_repo(temp.path(), "alpha-repo");
        let non_git_root = init_non_git_dir(temp.path(), "zeta-dir");

        let isolator = RoutingWorkspaceIsolator::new();
        let git_wt = isolator
            .open_thread_worktree(&git_root, "t-git", None)
            .expect("open git worktree");
        let shadow_dir = isolator
            .open_thread_worktree(&non_git_root, "t-shadow", None)
            .expect("open shadow copy");

        // Mixed search_paths including duplicate primary/child paths.
        let search_paths = vec![
            git_root.clone(),
            git_wt.clone(),
            non_git_root.clone(),
            shadow_dir.clone(),
        ];

        // Preferring the non-git root puts its primary + shadow entries first.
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

        // Preferring the git root puts its primary + worktree entries first,
        // without creating a duplicate shadow entry for the git repo.
        let prefer_git = isolator.list_worktrees(&search_paths, Some(&git_root));
        assert_eq!(prefer_git.len(), 4, "got: {prefer_git:#?}");
        assert_eq!(prefer_git[0].path, git_root);
        assert_eq!(prefer_git[1].path, git_wt);
        assert_eq!(prefer_git[2].path, non_git_root);
        assert_eq!(prefer_git[3].path, shadow_dir);

        // No preferred hint sorts alphabetically by repo name (alpha-repo before zeta-dir).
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
        let _env = EnvPairGuard::set(xdg_data.path(), &nested_cache);

        let non_git_root = init_non_git_dir(temp.path(), "plain-workspace");
        let isolator = RoutingWorkspaceIsolator::new();

        // Shadow lives inside a directory that happens to be under a git repo.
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
        assert!(listed.iter().any(|w| w.path == non_git_root && w.is_primary));
        assert!(listed
            .iter()
            .any(|w| w.path == shadow_dir && w.is_grein_managed && w.dirty_count == 1));

        // Shadow merge_back works cleanly via ShadowSnapshot on the routed shadow path.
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
        assert!(isolator.open_thread_worktree(&missing, "t-missing", None).is_err());
        assert_eq!(
            isolator.diff_preview(&missing, 20),
            "Worktree directory not found\n"
        );
        assert!(isolator.prune_worktrees(&missing).is_err());
    }
}
