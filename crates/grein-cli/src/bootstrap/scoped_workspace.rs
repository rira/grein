use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use grein_workspace::allocator::{ThreadId, WorkspaceError, WorktreeAllocator};
use grein_workspace::diff::compute_directory_diff_with_excludes;
use grein_workspace::git::{GitError, GitRepository};
use grein_workspace::port::WorkspaceIsolationPort;
use grein_workspace::shadow::{detect_git_environment, ShadowSnapshot, SHADOW_META_FILE};
use grein_workspace::worktrees::{
    list_repo_worktrees_with_base, prune_worktrees as git_prune_worktrees,
    remove_worktree as git_remove_worktree, resolve_primary_repo_root, resolve_worktree_toplevel,
    worktree_diff_preview, DiscoveredWorktree,
};
use serde::Deserialize;

fn path_basename(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

fn truncate_diff_preview(preview: String, max_lines: usize) -> String {
    let limit = max_lines.max(1);
    let lines: Vec<&str> = preview.lines().collect();
    if lines.len() > limit {
        let remaining = lines.len() - limit;
        let mut truncated = lines[..limit].join("\n");
        truncated.push_str(&format!("\n... ({remaining} more lines truncated)\n"));
        return truncated;
    }
    preview
}

fn worktree_sort_key<'a>(
    wt: &'a DiscoveredWorktree,
    preferred_root: Option<&Path>,
) -> (bool, String, &'a PathBuf, bool, String, &'a PathBuf) {
    let is_not_preferred = preferred_root != Some(wt.repo_root.as_path());
    let repo_name_lower = wt.repo_name.to_ascii_lowercase();
    let branch_or_basename = wt
        .branch
        .as_deref()
        .filter(|b| !b.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| path_basename(&wt.path));
    (
        is_not_preferred,
        repo_name_lower,
        &wt.repo_root,
        !wt.is_primary,
        branch_or_basename.to_ascii_lowercase(),
        &wt.path,
    )
}

#[derive(Debug, Deserialize)]
struct ShadowMetaRead {
    primary_root: PathBuf,
}

#[derive(Debug, Clone)]
pub struct ScopedWorkspaceIsolator {
    worktrees_base: Option<PathBuf>,
    shadow_base: Option<PathBuf>,
}

impl ScopedWorkspaceIsolator {
    pub fn new(worktrees_base: Option<PathBuf>, shadow_base: Option<PathBuf>) -> Self {
        Self {
            worktrees_base,
            shadow_base,
        }
    }

    fn worktrees_dir_for(&self, primary_root: &Path) -> PathBuf {
        match &self.worktrees_base {
            Some(base) => grein_core::paths::worktrees_dir_for_repo_with_base(base, primary_root),
            None => grein_core::paths::worktrees_dir_for_repo(primary_root),
        }
    }

    fn shadow_dir_for(&self, primary_root: &Path) -> PathBuf {
        match &self.shadow_base {
            Some(base) => {
                grein_core::paths::shadow_dir_for_workspace_with_base(base, primary_root)
            }
            None => grein_core::paths::shadow_dir_for_workspace(primary_root),
        }
    }

    fn read_shadow_primary_root(shadow_base: &Path) -> Option<PathBuf> {
        let bytes = fs::read(shadow_base.join(SHADOW_META_FILE)).ok()?;
        let meta: ShadowMetaRead = serde_json::from_slice(&bytes).ok()?;
        (!meta.primary_root.as_os_str().is_empty()).then_some(meta.primary_root)
    }

    fn resolve_shadow_pair(path: &Path) -> Option<(PathBuf, PathBuf)> {
        let canon = fs::canonicalize(path).ok()?;
        let mut cur: Option<&Path> = Some(canon.as_path());
        while let Some(node) = cur {
            let parent = node.parent()?;
            if node.is_dir() {
                if let Some(primary) = Self::read_shadow_primary_root(parent) {
                    let primary_canon = fs::canonicalize(&primary).unwrap_or(primary);
                    return Some((primary_canon, node.to_path_buf()));
                }
            }
            cur = Some(parent);
        }
        None
    }

    fn resolve_shadow_primary_dir(path: &Path) -> Option<PathBuf> {
        if let Some((primary, _)) = Self::resolve_shadow_pair(path) {
            return Some(primary);
        }
        path.is_dir().then(|| fs::canonicalize(path).ok()).flatten()
    }

    fn is_shadow_workspace(path: &Path) -> bool {
        Self::resolve_shadow_pair(path).is_some()
    }

    fn is_git_workspace(path: &Path) -> bool {
        path.is_dir() && !Self::is_shadow_workspace(path) && detect_git_environment(path)
    }

    fn validate_thread_id(thread_id: &str) -> Result<&str, WorkspaceError> {
        let trimmed = thread_id.trim();
        if trimmed.is_empty()
            || trimmed == "."
            || trimmed == ".."
            || trimmed.contains(['/', '\\'])
        {
            return Err(WorkspaceError::InvalidPath);
        }
        Ok(trimmed)
    }

    fn shadow_excludes(&self, primary: &Path, shadow: &Path) -> Vec<PathBuf> {
        let mut excludes = vec![shadow.to_path_buf()];
        if let Some(parent) = shadow.parent() {
            excludes.push(parent.to_path_buf());
        }
        if let Some(base) = &self.shadow_base {
            if !primary.starts_with(base) {
                excludes.push(base.clone());
            }
        }
        let cache_base = grein_core::paths::cache_base_dir();
        if !primary.starts_with(&cache_base) {
            excludes.push(cache_base);
        }
        excludes
    }

    fn count_shadow_diff_files(&self, primary: &Path, shadow: &Path) -> usize {
        let excludes = self.shadow_excludes(primary, shadow);
        compute_directory_diff_with_excludes(primary, shadow, &excludes)
            .map(|diff| {
                diff.lines()
                    .filter(|l| l.starts_with("--- a/") || l.starts_with("Binary files "))
                    .count()
            })
            .unwrap_or(0)
    }

    fn open_git_worktree(
        &self,
        workspace_root: &Path,
        thread_id: &str,
        current_cwd: Option<&Path>,
    ) -> Result<PathBuf, WorkspaceError> {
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

        let worktrees_base = self.worktrees_dir_for(&primary_root);
        let canonical_wt_base =
            fs::canonicalize(&worktrees_base).unwrap_or_else(|_| worktrees_base.clone());

        if let Some(cur_path) = current_cwd.filter(|p| p.is_dir()) {
            if let Some(toplevel) = resolve_worktree_toplevel(cur_path) {
                if toplevel.starts_with(&canonical_wt_base) && toplevel.join(".git").exists() {
                    return Ok(toplevel);
                }
            }
        }

        let legacy_dir = worktrees_base.join(thread_id);
        if legacy_dir.is_dir() && legacy_dir.join(".git").exists() {
            return Ok(fs::canonicalize(&legacy_dir).unwrap_or(legacy_dir));
        }

        let allocator =
            WorktreeAllocator::with_worktrees_base(GitRepository::new(primary_root), worktrees_base);
        let mut session = allocator.open_session_auto_named(ThreadId::from(thread_id))?;
        session.transition_to_isolated_worktree()?;
        let dir = session.working_directory().to_path_buf();
        Ok(fs::canonicalize(&dir).unwrap_or(dir))
    }

    fn open_shadow_workspace(
        &self,
        workspace_root: &Path,
        thread_id: &str,
        current_cwd: Option<&Path>,
    ) -> Result<PathBuf, WorkspaceError> {
        let tid = Self::validate_thread_id(thread_id)?;
        let primary_root = Self::resolve_shadow_primary_dir(workspace_root)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "workspace root not found"))?;
        let shadow_base = self.shadow_dir_for(&primary_root);
        let canonical_shadow_base =
            fs::canonicalize(&shadow_base).unwrap_or_else(|_| shadow_base.clone());

        if let Some(cur_path) = current_cwd.filter(|p| p.is_dir()) {
            if let Some((cur_primary, shadow_root)) = Self::resolve_shadow_pair(cur_path) {
                if cur_primary == primary_root && shadow_root.starts_with(&canonical_shadow_base) {
                    return Ok(shadow_root);
                }
            }
        }

        let existing = shadow_base.join(tid);
        if existing.is_dir() {
            return Ok(fs::canonicalize(&existing).unwrap_or(existing));
        }

        let snapshot = ShadowSnapshot::create_in_base(&primary_root, &shadow_base, tid)?;
        Ok(fs::canonicalize(snapshot.shadow_path())
            .unwrap_or_else(|_| snapshot.shadow_path().to_path_buf()))
    }
}

impl WorkspaceIsolationPort for ScopedWorkspaceIsolator {
    fn open_thread_worktree(
        &self,
        workspace_root: &Path,
        thread_id: &str,
        current_cwd: Option<&Path>,
    ) -> Result<PathBuf, WorkspaceError> {
        if Self::is_git_workspace(workspace_root) {
            self.open_git_worktree(workspace_root, thread_id, current_cwd)
        } else {
            self.open_shadow_workspace(workspace_root, thread_id, current_cwd)
        }
    }

    fn list_worktrees(
        &self,
        search_paths: &[PathBuf],
        preferred_repo_hint: Option<&Path>,
    ) -> Vec<DiscoveredWorktree> {
        let mut git_roots = HashSet::new();
        let mut shadow_roots = HashSet::new();
        for path in search_paths.iter().map(PathBuf::as_path).chain(preferred_repo_hint) {
            if Self::is_git_workspace(path) {
                if let Some(root) = resolve_primary_repo_root(path) {
                    git_roots.insert(root);
                }
            } else if path.is_dir() {
                if let Some(root) = Self::resolve_shadow_primary_dir(path) {
                    shadow_roots.insert(root);
                }
            }
        }

        let preferred_root = match preferred_repo_hint {
            Some(hint) if Self::is_git_workspace(hint) => resolve_primary_repo_root(hint),
            Some(hint) => Self::resolve_shadow_primary_dir(hint),
            None => None,
        };

        let mut merged = Vec::new();
        for root in git_roots {
            let wt_dir = self.worktrees_dir_for(&root);
            merged.extend(list_repo_worktrees_with_base(&root, Some(&wt_dir)));
        }
        for repo_root in shadow_roots {
            let repo_name = path_basename(&repo_root);
            merged.push(DiscoveredWorktree {
                repo_root: repo_root.clone(),
                repo_name: repo_name.clone(),
                path: repo_root.clone(),
                branch: None,
                head_short: None,
                is_primary: true,
                is_detached: false,
                is_grein_managed: false,
                dirty_count: 0,
                added_lines: 0,
                deleted_lines: 0,
            });
            let shadow_base = self.shadow_dir_for(&repo_root);
            if let Ok(read_dir) = fs::read_dir(&shadow_base) {
                for entry in read_dir.flatten() {
                    let path = entry.path();
                    if !path.is_dir() {
                        continue;
                    }
                    let Ok(canon_path) = fs::canonicalize(&path) else {
                        continue;
                    };
                    let dir_name = path_basename(&canon_path);
                    let dirty_count = self.count_shadow_diff_files(&repo_root, &canon_path);
                    merged.push(DiscoveredWorktree {
                        repo_root: repo_root.clone(),
                        repo_name: repo_name.clone(),
                        path: canon_path,
                        branch: Some(format!("shadow-{dir_name}")),
                        head_short: None,
                        is_primary: false,
                        is_detached: false,
                        is_grein_managed: true,
                        dirty_count,
                        added_lines: 0,
                        deleted_lines: 0,
                    });
                }
            }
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
            return worktree_diff_preview(path, max_lines);
        }
        if !path.is_dir() {
            return "Worktree directory not found\n".to_string();
        }
        let Some((primary_root, shadow_root)) = Self::resolve_shadow_pair(path) else {
            return "Not a shadow workspace\n".to_string();
        };
        let excludes = self.shadow_excludes(&primary_root, &shadow_root);
        match compute_directory_diff_with_excludes(&primary_root, &shadow_root, &excludes) {
            Ok(diff) if diff.trim().is_empty() => {
                "Clean working tree (no uncommitted changes)\n".to_string()
            }
            Ok(diff) => truncate_diff_preview(diff, max_lines),
            Err(err) => format!("Failed to compute shadow diff: {err}\n"),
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
            return git_remove_worktree(repo_root, target_path, force, delete_branch);
        }
        let primary_root = Self::resolve_shadow_primary_dir(repo_root).ok_or_else(|| {
            WorkspaceError::GitError(format!("Not a workspace directory: {}", repo_root.display()))
        })?;
        let canonical_target = fs::canonicalize(target_path).map_err(|_| {
            WorkspaceError::GitError(format!(
                "Unknown or missing shadow path: {}",
                target_path.display()
            ))
        })?;
        if canonical_target == primary_root {
            return Err(WorkspaceError::GitError(
                "Cannot remove the primary worktree".to_string(),
            ));
        }
        let raw_shadow_base = self.shadow_dir_for(&primary_root);
        let shadow_base = fs::canonicalize(&raw_shadow_base).unwrap_or(raw_shadow_base);
        if canonical_target.parent() != Some(shadow_base.as_path()) || !canonical_target.is_dir() {
            return Err(WorkspaceError::GitError(format!(
                "Path is not a managed shadow workspace of {}: {}",
                primary_root.display(),
                canonical_target.display()
            )));
        }
        if !force {
            let excludes = self.shadow_excludes(&primary_root, &canonical_target);
            let diff =
                compute_directory_diff_with_excludes(&primary_root, &canonical_target, &excludes)?;
            if !diff.trim().is_empty() {
                return Err(WorkspaceError::GitError(format!(
                    "shadow workspace {} has uncommitted changes; pass force=true to remove",
                    canonical_target.display()
                )));
            }
        }
        fs::remove_dir_all(&canonical_target)?;
        Ok(None)
    }

    fn prune_worktrees(&self, repo_hint: &Path) -> Result<String, WorkspaceError> {
        if Self::is_git_workspace(repo_hint) {
            return git_prune_worktrees(repo_hint);
        }
        let primary_root = Self::resolve_shadow_primary_dir(repo_hint).ok_or_else(|| {
            WorkspaceError::GitError(format!("Not a workspace directory: {}", repo_hint.display()))
        })?;
        let shadow_base = self.shadow_dir_for(&primary_root);
        if shadow_base.is_dir() {
            let has_shadows = fs::read_dir(&shadow_base)?
                .filter_map(Result::ok)
                .any(|entry| entry.file_name() != SHADOW_META_FILE);
            if !has_shadows {
                let _ = fs::remove_dir_all(&shadow_base);
            }
        }
        Ok("Shadow workspaces clean (nothing to prune)".to_string())
    }
}
