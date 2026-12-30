use std::path::{Path, PathBuf};
use std::sync::Arc;

use grein_core::paths::expand_tilde_with_home;
use grein_core::port::outbound::PreferenceRepository;
use grein_workspace::driver::{EnvLookup, GitWorktreeDriver, WorktreesBaseResolver};

/// Resolves the configured worktrees base directory for `primary_repo_root`
/// according to the precedence chain:
/// 1. Explicit fixed override (`--sandbox`)
/// 2. `GREIN_WORKTREE_DIR` environment variable
/// 3. Per-repository SQLite preference (`workspace_worktree_roots`)
/// 4. Global SQLite preference (`[workspace] worktree_root`)
/// 5. `None` (caller falls back to default `data_base_dir().join("worktrees")`)
#[must_use]
pub fn resolve_worktrees_base_for_repo_with_env(
    sandbox_worktrees_base: Option<&Path>,
    grein_worktree_dir: Option<&str>,
    home: Option<&str>,
    prefs: Option<&dyn PreferenceRepository>,
    primary_repo_root: &Path,
) -> Option<PathBuf> {
    if let Some(sandbox_base) = sandbox_worktrees_base {
        return Some(sandbox_base.to_path_buf());
    }
    if let Some(env_dir) = grein_worktree_dir.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(expand_tilde_with_home(env_dir, home));
    }
    if let Some(repo_prefs) = prefs {
        match repo_prefs.repo_worktree_root(primary_repo_root) {
            Ok(Some(path)) => return Some(path),
            Ok(None) => {}
            Err(err) => {
                tracing::warn!(
                    repo = %primary_repo_root.display(),
                    error = %err,
                    "failed to read per-repo worktree_root preference"
                );
            }
        }
        match repo_prefs.worktree_root() {
            Ok(Some(path)) => return Some(path),
            Ok(None) => {}
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    "failed to read global worktree_root preference"
                );
            }
        }
    }
    None
}

pub(crate) fn build_worktrees_base_resolver_with_env(
    prefs: Option<Arc<dyn PreferenceRepository>>,
    env_lookup: EnvLookup,
) -> WorktreesBaseResolver {
    Arc::new(move |primary_repo_root: &Path| {
        let grein_wt = env_lookup("GREIN_WORKTREE_DIR");
        let home = env_lookup("HOME");
        resolve_worktrees_base_for_repo_with_env(
            None,
            grein_wt.as_deref(),
            home.as_deref(),
            prefs.as_deref(),
            primary_repo_root,
        )
    })
}

pub(crate) fn build_worktrees_base_resolver(
    prefs: Option<Arc<dyn PreferenceRepository>>,
) -> WorktreesBaseResolver {
    build_worktrees_base_resolver_with_env(prefs, Arc::new(|key: &str| std::env::var(key).ok()))
}

pub(crate) fn build_git_worktree_driver(
    worktrees_base_dir: Option<&Path>,
    worktrees_resolver: Option<WorktreesBaseResolver>,
) -> GitWorktreeDriver {
    match (worktrees_base_dir, worktrees_resolver) {
        (Some(base), _) => GitWorktreeDriver::with_worktrees_base(base.to_path_buf()),
        (None, Some(resolver)) => GitWorktreeDriver::with_worktrees_resolver(resolver),
        (None, None) => GitWorktreeDriver::new(),
    }
}
