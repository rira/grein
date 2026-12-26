use std::collections::HashSet;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use async_trait::async_trait;

use super::git::EnvLookup;
use crate::allocator::{validate_thread_id, WorkspaceError};
use crate::diff::{
    compute_directory_diff_stats_with_excludes, compute_directory_diff_with_excludes,
    compute_directory_restore_counts, count_dirty_files, has_dirty_files,
};
use crate::git_status::inspect_git_status;
use crate::port::{
    AllocatedWorktree, ApplyOutcome, ApplyPreflightReport, ApplyPreflightStatus,
    CapturedSnapshot, SnapshotDiffOutput, SnapshotHandle, SnapshotRestoreStats,
    WorkspaceIsolationPort, WorkspaceSnapshotPort, WorktreeDeltaStats, WorktreePatchPort,
};
use crate::shadow::{
    build_diff_exclude_paths_with_cache_base, detect_git_environment, ShadowSnapshot,
};
use crate::worktrees::{path_basename, truncate_diff_preview, DiscoveredWorktree};

/// Non-git shadow-directory isolator implementing [`WorkspaceIsolationPort`] via [`ShadowSnapshot`] and [`crate::diff`].
#[derive(Clone, Default)]
pub struct ShadowCopyIsolator {
    shadow_base: Option<PathBuf>,
    snapshots_base_dir: Option<PathBuf>,
    env_lookup: Option<EnvLookup>,
}

impl fmt::Debug for ShadowCopyIsolator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ShadowCopyIsolator")
            .field("shadow_base", &self.shadow_base)
            .field("snapshots_base_dir", &self.snapshots_base_dir)
            .field("has_env_lookup", &self.env_lookup.is_some())
            .finish()
    }
}

impl ShadowCopyIsolator {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_shadow_base(base: impl Into<PathBuf>) -> Self {
        Self {
            shadow_base: Some(base.into()),
            snapshots_base_dir: None,
            env_lookup: None,
        }
    }

    pub fn with_env_lookup(env_lookup: EnvLookup) -> Self {
        Self {
            shadow_base: None,
            snapshots_base_dir: None,
            env_lookup: Some(env_lookup),
        }
    }

    pub fn with_snapshots_base_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.snapshots_base_dir = Some(dir.into());
        self
    }

    fn resolve_cache_base_dir(&self) -> PathBuf {
        if let Some(lookup) = &self.env_lookup {
            let grein_cache = lookup("GREIN_CACHE_DIR");
            let xdg_cache = lookup("XDG_CACHE_HOME");
            let home = lookup("HOME");
            return grein_core::paths::resolve_cache_base_from_env(
                grein_cache.as_deref(),
                xdg_cache.as_deref(),
                home.as_deref(),
            );
        }
        if let Some(base) = &self.shadow_base {
            return base.clone();
        }
        grein_core::paths::cache_base_dir()
    }

    fn resolve_shadow_base_dir(&self) -> PathBuf {
        if let Some(base) = &self.shadow_base {
            return base.clone();
        }
        if self.env_lookup.is_some() {
            return self.resolve_cache_base_dir().join("shadow");
        }
        grein_core::paths::shadow_base_dir()
    }

    fn shadow_dir_for_workspace(&self, workspace_root: &Path) -> PathBuf {
        grein_core::paths::shadow_dir_for_workspace_with_base(
            &self.resolve_shadow_base_dir(),
            workspace_root,
        )
    }

    fn resolve_snapshots_base_dir(&self) -> PathBuf {
        if let Some(dir) = &self.snapshots_base_dir {
            return dir.clone();
        }
        let shadow_base = self.resolve_shadow_base_dir();
        if shadow_base.file_name().is_some() {
            shadow_base.with_file_name("snapshots")
        } else {
            shadow_base.join("snapshots")
        }
    }

    fn snapshots_dir_for_workspace(&self, primary_root: &Path) -> PathBuf {
        grein_core::paths::shadow_dir_for_workspace_with_base(
            &self.resolve_snapshots_base_dir(),
            primary_root,
        )
    }

    fn validate_thread_id(thread_id: &str) -> Result<&str, WorkspaceError> {
        validate_thread_id(thread_id)
    }

    pub(crate) fn resolve_shadow_pair(path: &Path) -> Option<(PathBuf, PathBuf)> {
        let canon = fs::canonicalize(path).ok()?;
        let mut cur: Option<&Path> = Some(canon.as_path());
        while let Some(node) = cur {
            let parent = node.parent()?;
            if node.is_dir() {
                if let Some(primary) = crate::shadow::read_shadow_primary_root(parent) {
                    let primary_canon = fs::canonicalize(&primary).unwrap_or(primary);
                    return Some((primary_canon, node.to_path_buf()));
                }
            }
            cur = Some(parent);
        }
        None
    }

    pub(crate) fn resolve_primary_dir(path: &Path) -> Option<PathBuf> {
        if let Some((primary, _)) = Self::resolve_shadow_pair(path) {
            return Some(primary);
        }
        if path.is_dir() {
            fs::canonicalize(path).ok()
        } else {
            None
        }
    }

    fn count_diff_files(&self, primary: &Path, shadow: &Path) -> usize {
        let cache_base = self.resolve_cache_base_dir();
        let excludes = build_diff_exclude_paths_with_cache_base(primary, shadow, &cache_base);
        count_dirty_files(primary, shadow, &excludes).unwrap_or(0)
    }

    fn resolve_contained_snapshot_path(
        &self,
        primary_root: &Path,
        handle: &SnapshotHandle,
    ) -> Result<PathBuf, WorkspaceError> {
        self.resolve_contained_snapshot_path_inner(primary_root, handle, false)?
            .ok_or(WorkspaceError::InvalidPath)
    }

    fn resolve_contained_snapshot_path_inner(
        &self,
        primary_root: &Path,
        handle: &SnapshotHandle,
        allow_missing_expected_parent: bool,
    ) -> Result<Option<PathBuf>, WorkspaceError> {
        if handle.backend_is_git {
            return Err(WorkspaceError::GitError(
                "Snapshot handle belongs to the git backend, not the shadow backend".to_string(),
            ));
        }
        let snapshot_id = crate::snapshot_git::validate_snapshot_id(&handle.snapshot_id)?;
        let snap_path = handle.shadow_path.as_deref().ok_or_else(|| {
            WorkspaceError::GitError("Shadow snapshot handle missing shadow_path".to_string())
        })?;
        if snap_path.file_name().and_then(|n| n.to_str()) != Some(snapshot_id) {
            return Err(WorkspaceError::InvalidPath);
        }
        let snap_parent = snap_path.parent().ok_or(WorkspaceError::InvalidPath)?;
        let actual_primary = Self::resolve_primary_dir(primary_root).unwrap_or_else(|| {
            fs::canonicalize(primary_root).unwrap_or_else(|_| primary_root.to_path_buf())
        });
        let expected_dir = self.snapshots_dir_for_workspace(&actual_primary);
        if fs::symlink_metadata(&expected_dir).is_ok_and(|meta| meta.file_type().is_symlink()) {
            return Err(WorkspaceError::InvalidPath);
        }
        let canon_anc = |path: &Path| -> Option<PathBuf> {
            let (mut cur, mut tail) = (path, Vec::new());
            loop { match fs::canonicalize(cur) {
                Ok(mut c) => { c.extend(tail.into_iter().rev()); return Some(c); }
                Err(e) if e.kind() == io::ErrorKind::NotFound
                    && !fs::symlink_metadata(cur).is_ok_and(|m| m.file_type().is_symlink()) => {
                    let (p, n) = (cur.parent()?, cur.file_name()?);
                    if p == cur { return None; }
                    tail.push(n); cur = p;
                }
                Err(_) => return None,
            }}
        };
        let parent_canon = match fs::canonicalize(snap_parent) {
            Ok(canon) => canon,
            Err(err) if allow_missing_expected_parent && err.kind() == io::ErrorKind::NotFound
                && canon_anc(snap_parent).zip(canon_anc(&expected_dir)).is_some_and(|(a, b)| a == b)
                && matches!(fs::symlink_metadata(snap_parent), Err(m) if m.kind() == io::ErrorKind::NotFound) => return Ok(None),
            Err(_) => return Err(WorkspaceError::InvalidPath),
        };
        let expected_canon = fs::canonicalize(&expected_dir).unwrap_or(expected_dir);
        if parent_canon != expected_canon {
            return Err(WorkspaceError::InvalidPath);
        }
        let meta_conflicts = crate::shadow::read_shadow_primary_root(&parent_canon)
            .map(|p| fs::canonicalize(&p).unwrap_or(p))
            .is_some_and(|p| p != actual_primary);
        if meta_conflicts {
            return Err(WorkspaceError::InvalidPath);
        }
        let joined = parent_canon.join(snapshot_id);
        if joined == actual_primary {
            return Err(WorkspaceError::InvalidPath);
        }
        Ok(Some(joined))
    }

    fn require_real_snapshot_dir(snap_path: &Path) -> Result<PathBuf, WorkspaceError> {
        match fs::symlink_metadata(snap_path) {
            Ok(meta) if meta.file_type().is_dir() => {
                Ok(fs::canonicalize(snap_path).unwrap_or_else(|_| snap_path.to_path_buf()))
            }
            Ok(meta) if meta.file_type().is_symlink() => Err(WorkspaceError::InvalidPath),
            Ok(_) | Err(_) => Err(WorkspaceError::GitError(format!(
                "Snapshot directory not found: {}",
                snap_path.display()
            ))),
        }
    }
}

impl WorkspaceIsolationPort for ShadowCopyIsolator {
    fn open_thread_worktree(
        &self,
        workspace_root: &Path,
        thread_id: &str,
        current_cwd: Option<&Path>,
    ) -> Result<PathBuf, WorkspaceError> {
        let tid = Self::validate_thread_id(thread_id)?;
        let primary_root = Self::resolve_primary_dir(workspace_root)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "workspace root not found"))?;
        let shadow_base = self.shadow_dir_for_workspace(&primary_root);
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

        let cache_base = self.resolve_cache_base_dir();
        let snapshot = ShadowSnapshot::create_in_base_with_meta_root_and_cache_base(
            &primary_root,
            &primary_root,
            &shadow_base,
            tid,
            &cache_base,
        )?;
        Ok(fs::canonicalize(snapshot.shadow_path())
            .unwrap_or_else(|_| snapshot.shadow_path().to_path_buf()))
    }

    fn list_worktrees(
        &self,
        search_paths: &[PathBuf],
        preferred_repo_hint: Option<&Path>,
    ) -> Vec<DiscoveredWorktree> {
        let preferred_root = preferred_repo_hint.and_then(Self::resolve_primary_dir);

        let mut seen_roots = HashSet::new();
        for path in search_paths.iter().map(PathBuf::as_path).chain(preferred_repo_hint) {
            if let Some(root) = Self::resolve_primary_dir(path) {
                seen_roots.insert(root);
            }
        }

        let mut entries = Vec::new();
        for repo_root in seen_roots {
            let repo_name = path_basename(&repo_root);
            entries.push(DiscoveredWorktree {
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

            let shadow_base = self.shadow_dir_for_workspace(&repo_root);
            if let Ok(read_dir) = fs::read_dir(&shadow_base) {
                for entry in read_dir.flatten() {
                    let Ok(ft) = entry.file_type() else {
                        continue;
                    };
                    if !ft.is_dir() {
                        continue;
                    }
                    if entry
                        .file_name()
                        .to_string_lossy()
                        .starts_with(crate::shadow::SHADOW_STAGING_PREFIX)
                    {
                        continue;
                    }
                    let path = entry.path();
                    let Ok(canon_path) = fs::canonicalize(&path) else {
                        continue;
                    };
                    let dir_name = path_basename(&canon_path);
                    let dirty_count = self.count_diff_files(&repo_root, &canon_path);
                    entries.push(DiscoveredWorktree {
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

        entries.sort_by(|a, b| {
            (
                preferred_root.as_deref() != Some(a.repo_root.as_path()),
                a.repo_name.to_ascii_lowercase(),
                &a.repo_root,
                !a.is_primary,
                &a.path,
            )
                .cmp(&(
                    preferred_root.as_deref() != Some(b.repo_root.as_path()),
                    b.repo_name.to_ascii_lowercase(),
                    &b.repo_root,
                    !b.is_primary,
                    &b.path,
                ))
        });

        entries
    }

    fn diff_preview(&self, path: &Path, max_lines: usize) -> String {
        if !path.is_dir() {
            return "Worktree directory not found\n".to_string();
        }
        let Some((primary_root, shadow_root)) = Self::resolve_shadow_pair(path) else {
            return "Not a shadow workspace\n".to_string();
        };
        let cache_base = self.resolve_cache_base_dir();
        let excludes =
            build_diff_exclude_paths_with_cache_base(&primary_root, &shadow_root, &cache_base);
        match compute_directory_diff_with_excludes(&primary_root, &shadow_root, &excludes) {
            Ok((diff, _)) if diff.trim().is_empty() => {
                "Clean working tree (no uncommitted changes)\n".to_string()
            }
            Ok((diff, _)) => truncate_diff_preview(diff, max_lines),
            Err(err) => format!("Failed to compute shadow diff: {err}\n"),
        }
    }

    fn remove_worktree(
        &self,
        repo_root: &Path,
        target_path: &Path,
        force: bool,
        _delete_branch: bool,
    ) -> Result<Option<String>, WorkspaceError> {
        let primary_root = Self::resolve_primary_dir(repo_root).ok_or_else(|| {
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
        let raw_shadow_base = self.shadow_dir_for_workspace(&primary_root);
        let shadow_base = fs::canonicalize(&raw_shadow_base).unwrap_or(raw_shadow_base);
        if canonical_target.parent() != Some(shadow_base.as_path()) || !canonical_target.is_dir() {
            return Err(WorkspaceError::GitError(format!(
                "Path is not a managed shadow workspace of {}: {}",
                primary_root.display(),
                canonical_target.display()
            )));
        }
        if !force {
            let cache_base = self.resolve_cache_base_dir();
            let excludes = build_diff_exclude_paths_with_cache_base(
                &primary_root,
                &canonical_target,
                &cache_base,
            );
            if has_dirty_files(&primary_root, &canonical_target, &excludes)? {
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
        let primary_root = Self::resolve_primary_dir(repo_hint).ok_or_else(|| {
            WorkspaceError::GitError(format!("Not a workspace directory: {}", repo_hint.display()))
        })?;
        let shadow_base = self.shadow_dir_for_workspace(&primary_root);
        if shadow_base.is_dir() {
            let has_shadows = fs::read_dir(&shadow_base)?
                .filter_map(Result::ok)
                .any(|entry| entry.file_name() != crate::shadow::SHADOW_META_FILE);
            if !has_shadows {
                let _ = fs::remove_dir_all(&shadow_base);
            }
        }
        Ok("Shadow workspaces clean (nothing to prune)".to_string())
    }

    fn as_any(&self) -> Option<&dyn std::any::Any> {
        Some(self)
    }
}

#[async_trait]
impl WorktreePatchPort for ShadowCopyIsolator {
    async fn create_worktree_at_ref(
        &self,
        primary_root: &Path,
        slug: &str,
        _branch_name: &str,
        _base_ref: Option<&str>,
    ) -> Result<AllocatedWorktree, WorkspaceError> {
        let primary_root = primary_root.to_path_buf();
        let slug = slug.to_string();
        let isolator = self.clone();
        tokio::task::spawn_blocking(move || {
            let sid = Self::validate_thread_id(&slug)?;
            let actual_primary = Self::resolve_primary_dir(&primary_root)
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "workspace root not found"))?;
            let shadow_base = isolator.shadow_dir_for_workspace(&actual_primary);
            let dest = shadow_base.join(sid);
            if fs::symlink_metadata(&dest).is_ok() {
                return Err(WorkspaceError::GitError(format!(
                    "Shadow workspace already exists: {}",
                    dest.display()
                )));
            }
            let cache_base = isolator.resolve_cache_base_dir();
            let snapshot = ShadowSnapshot::create_in_base_with_meta_root_and_cache_base(
                &actual_primary,
                &actual_primary,
                &shadow_base,
                sid,
                &cache_base,
            )?;
            let path = fs::canonicalize(snapshot.shadow_path())
                .unwrap_or_else(|_| snapshot.shadow_path().to_path_buf());
            Ok(AllocatedWorktree {
                primary_root: actual_primary,
                path,
                branch: None,
                base_ref: None,
            })
        })
        .await
        .map_err(|err| WorkspaceError::GitError(format!("shadow create task failed: {err}")))?
    }

    async fn compute_delta_from_base(
        &self,
        worktree_dir: &Path,
        _base_ref: Option<&str>,
    ) -> Result<WorktreeDeltaStats, WorkspaceError> {
        let worktree_dir = worktree_dir.to_path_buf();
        let isolator = self.clone();
        tokio::task::spawn_blocking(move || {
            let (primary_root, shadow_root) = Self::resolve_shadow_pair(&worktree_dir).ok_or_else(
                || WorkspaceError::GitError(format!("Not a shadow workspace: {}", worktree_dir.display())),
            )?;
            let cache_base = isolator.resolve_cache_base_dir();
            let excludes =
                build_diff_exclude_paths_with_cache_base(&primary_root, &shadow_root, &cache_base);
            let (files_changed, insertions, deletions) =
                compute_directory_diff_stats_with_excludes(&primary_root, &shadow_root, &excludes)?;
            Ok(WorktreeDeltaStats {
                files_changed,
                insertions,
                deletions,
                dirty: files_changed > 0,
            })
        })
        .await
        .map_err(|err| WorkspaceError::GitError(format!("shadow delta task failed: {err}")))?
    }

    async fn preview_apply_3way(
        &self,
        target_dir: &Path,
        _base_ref: Option<&str>,
        racer_dir: &Path,
    ) -> Result<ApplyPreflightReport, WorkspaceError> {
        let target_dir = target_dir.to_path_buf();
        let racer_dir = racer_dir.to_path_buf();
        tokio::task::spawn_blocking(move || {
            if !target_dir.is_dir() {
                return Err(WorkspaceError::GitError(format!(
                    "Target directory not found: {}",
                    target_dir.display()
                )));
            }
            let (shadow_primary, _shadow_root) =
                Self::resolve_shadow_pair(&racer_dir).ok_or_else(|| {
                    WorkspaceError::GitError(format!("Not a shadow workspace: {}", racer_dir.display()))
                })?;
            let target_canon =
                fs::canonicalize(&target_dir).unwrap_or_else(|_| target_dir.clone());
            if target_canon != shadow_primary {
                return Ok(ApplyPreflightReport {
                    status: ApplyPreflightStatus::Unsupported(
                        "Shadow workspace primary does not match target directory".to_string(),
                    ),
                    target_head_moved: false,
                });
            }
            if detect_git_environment(&target_canon) {
                if let Some(status) = inspect_git_status(&target_canon) {
                    if status.dirty_count > 0 {
                        return Ok(ApplyPreflightReport {
                            status: ApplyPreflightStatus::DirtyTarget {
                                dirty_files: status.dirty_count,
                            },
                            target_head_moved: false,
                        });
                    }
                }
            }
            Ok(ApplyPreflightReport {
                status: ApplyPreflightStatus::Clean,
                target_head_moved: false,
            })
        })
        .await
        .map_err(|err| WorkspaceError::GitError(format!("shadow preview task failed: {err}")))?
    }

    async fn apply_winner_3way(
        &self,
        target_dir: &Path,
        _base_ref: Option<&str>,
        racer_dir: &Path,
        allow_dirty_target: bool,
    ) -> Result<ApplyOutcome, WorkspaceError> {
        let target_dir = target_dir.to_path_buf();
        let racer_dir = racer_dir.to_path_buf();
        let isolator = self.clone();
        tokio::task::spawn_blocking(move || {
            if !target_dir.is_dir() {
                return Err(WorkspaceError::GitError(format!(
                    "Target directory not found: {}",
                    target_dir.display()
                )));
            }
            let (shadow_primary, shadow_root) =
                Self::resolve_shadow_pair(&racer_dir).ok_or_else(|| {
                    WorkspaceError::GitError(format!("Not a shadow workspace: {}", racer_dir.display()))
                })?;
            let target_canon =
                fs::canonicalize(&target_dir).unwrap_or_else(|_| target_dir.clone());
            if target_canon != shadow_primary {
                return Err(WorkspaceError::GitError(format!(
                    "Shadow workspace primary {} does not match target {}",
                    shadow_primary.display(),
                    target_canon.display()
                )));
            }
            if !allow_dirty_target
                && detect_git_environment(&target_canon)
                && inspect_git_status(&target_canon).is_some_and(|s| s.dirty_count > 0)
            {
                return Err(WorkspaceError::GitError(format!(
                    "Target workspace {} has uncommitted changes; refusing to apply",
                    target_canon.display()
                )));
            }
            let files_changed = isolator.count_diff_files(&target_canon, &shadow_root);
            if files_changed == 0 {
                return Ok(ApplyOutcome {
                    applied: true,
                    files_changed: 0,
                    conflicting_files: Vec::new(),
                    summary: "No file changes to apply".to_string(),
                });
            }
            let cache_base = isolator.resolve_cache_base_dir();
            let excludes =
                build_diff_exclude_paths_with_cache_base(&target_canon, &shadow_root, &cache_base);
            ShadowSnapshot::from_paths(target_canon, shadow_root)
                .merge_back_with_excludes(&excludes)?;
            Ok(ApplyOutcome {
                applied: true,
                files_changed,
                conflicting_files: Vec::new(),
                summary: format!("Synced {files_changed} file(s) from shadow workspace"),
            })
        })
        .await
        .map_err(|err| WorkspaceError::GitError(format!("shadow apply task failed: {err}")))?
    }
}

#[async_trait]
impl WorkspaceSnapshotPort for ShadowCopyIsolator {
    async fn capture_snapshot(
        &self,
        worktree_dir: &Path,
        snapshot_id: &str,
    ) -> Result<CapturedSnapshot, WorkspaceError> {
        let dir = worktree_dir.to_path_buf();
        let id = snapshot_id.to_string();
        let isolator = self.clone();
        tokio::task::spawn_blocking(move || {
            let snapshot_id = crate::snapshot_git::validate_snapshot_id(&id)?;
            if !dir.is_dir() {
                return Err(WorkspaceError::GitError(format!(
                    "Workspace directory not found: {}",
                    dir.display()
                )));
            }
            let worktree_canon = fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
            let primary_root = Self::resolve_shadow_pair(&worktree_canon)
                .map(|(primary, _)| primary)
                .unwrap_or_else(|| worktree_canon.clone());
            let snapshots_dir = isolator.snapshots_dir_for_workspace(&primary_root);
            let cache_base = isolator.resolve_cache_base_dir();
            let snap = ShadowSnapshot::create_in_base_with_meta_root_and_cache_base(
                &worktree_canon,
                &primary_root,
                &snapshots_dir,
                snapshot_id,
                &cache_base,
            )?;
            let snap_path = fs::canonicalize(snap.shadow_path())
                .unwrap_or_else(|_| snap.shadow_path().to_path_buf());
            let (files_changed, insertions, deletions) = if worktree_canon != primary_root {
                let excludes =
                    build_diff_exclude_paths_with_cache_base(&primary_root, &snap_path, &cache_base);
                compute_directory_diff_stats_with_excludes(&primary_root, &snap_path, &excludes)?
            } else {
                (0, 0, 0)
            };
            Ok(CapturedSnapshot {
                handle: SnapshotHandle {
                    snapshot_id: snapshot_id.to_string(),
                    backend_is_git: false,
                    git_ref: None,
                    commit_oid: None,
                    tree_oid: None,
                    shadow_path: Some(snap_path),
                },
                base_head_oid: None,
                base_branch: None,
                files_changed,
                insertions,
                deletions,
            })
        })
        .await
        .map_err(|err| {
            WorkspaceError::GitError(format!("shadow snapshot capture task failed: {err}"))
        })?
    }

    async fn restore_snapshot_in_place(
        &self,
        worktree_dir: &Path,
        handle: &SnapshotHandle,
    ) -> Result<SnapshotRestoreStats, WorkspaceError> {
        let dir = worktree_dir.to_path_buf();
        let handle = handle.clone();
        let isolator = self.clone();
        tokio::task::spawn_blocking(move || {
            if !dir.is_dir() {
                return Err(WorkspaceError::GitError(format!(
                    "Workspace directory not found: {}",
                    dir.display()
                )));
            }
            let worktree_canon = fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
            let primary_root = Self::resolve_shadow_pair(&worktree_canon)
                .map(|(primary, _)| primary)
                .unwrap_or_else(|| worktree_canon.clone());
            let contained = isolator.resolve_contained_snapshot_path(&primary_root, &handle)?;
            let snap_canon = Self::require_real_snapshot_dir(&contained)?;
            let cache_base = isolator.resolve_cache_base_dir();
            let excludes =
                build_diff_exclude_paths_with_cache_base(&worktree_canon, &snap_canon, &cache_base);

            let (files_restored, files_removed) =
                compute_directory_restore_counts(&worktree_canon, &snap_canon, &excludes)?;
            if files_restored == 0 && files_removed == 0 {
                return Ok(SnapshotRestoreStats {
                    files_restored: 0,
                    files_removed: 0,
                    was_noop: true,
                });
            }

            ShadowSnapshot::from_paths(worktree_canon, snap_canon)
                .merge_back_with_excludes(&excludes)?;
            Ok(SnapshotRestoreStats {
                files_restored,
                files_removed,
                was_noop: false,
            })
        })
        .await
        .map_err(|err| {
            WorkspaceError::GitError(format!("shadow snapshot restore task failed: {err}"))
        })?
    }

    async fn fork_worktree_from_snapshot(
        &self,
        primary_root: &Path,
        handle: &SnapshotHandle,
        slug: &str,
        _branch_name: &str,
    ) -> Result<AllocatedWorktree, WorkspaceError> {
        let primary_root = primary_root.to_path_buf();
        let handle = handle.clone();
        let slug = slug.to_string();
        let isolator = self.clone();
        tokio::task::spawn_blocking(move || {
            let sid = Self::validate_thread_id(&slug)?;
            let actual_primary = Self::resolve_primary_dir(&primary_root)
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "workspace root not found"))?;
            let contained = isolator.resolve_contained_snapshot_path(&actual_primary, &handle)?;
            let snap_canon = Self::require_real_snapshot_dir(&contained)?;
            let shadow_base = isolator.shadow_dir_for_workspace(&actual_primary);
            let dest = shadow_base.join(sid);
            if fs::symlink_metadata(&dest).is_ok() {
                return Err(WorkspaceError::GitError(format!(
                    "Shadow workspace already exists: {}",
                    dest.display()
                )));
            }
            let cache_base = isolator.resolve_cache_base_dir();
            let forked = ShadowSnapshot::create_in_base_with_meta_root_and_cache_base(
                &snap_canon,
                &actual_primary,
                &shadow_base,
                sid,
                &cache_base,
            )?;
            let path = fs::canonicalize(forked.shadow_path())
                .unwrap_or_else(|_| forked.shadow_path().to_path_buf());
            Ok(AllocatedWorktree {
                primary_root: actual_primary,
                path,
                branch: None,
                base_ref: None,
            })
        })
        .await
        .map_err(|err| {
            WorkspaceError::GitError(format!("shadow snapshot fork task failed: {err}"))
        })?
    }

    async fn diff_snapshots(
        &self,
        worktree_dir: &Path,
        from: &SnapshotHandle,
        to: Option<&SnapshotHandle>,
        max_lines: usize,
    ) -> Result<SnapshotDiffOutput, WorkspaceError> {
        let worktree_dir = worktree_dir.to_path_buf();
        let from = from.clone();
        let to = to.cloned();
        let isolator = self.clone();
        tokio::task::spawn_blocking(move || {
            let worktree_canon =
                fs::canonicalize(&worktree_dir).unwrap_or_else(|_| worktree_dir.clone());
            let primary_root = Self::resolve_shadow_pair(&worktree_canon)
                .map(|(primary, _)| primary)
                .unwrap_or_else(|| worktree_canon.clone());
            let from_contained = isolator.resolve_contained_snapshot_path(&primary_root, &from)?;
            let from_canon = Self::require_real_snapshot_dir(&from_contained)?;
            let to_canon = match to.as_ref() {
                Some(target) => {
                    let target_contained =
                        isolator.resolve_contained_snapshot_path(&primary_root, target)?;
                    Self::require_real_snapshot_dir(&target_contained)?
                }
                None => {
                    if !worktree_dir.is_dir() {
                        return Err(WorkspaceError::GitError(format!(
                            "Target directory not found: {}",
                            worktree_dir.display()
                        )));
                    }
                    worktree_canon
                }
            };
            let excludes = if to.is_none() {
                let cache_base = isolator.resolve_cache_base_dir();
                build_diff_exclude_paths_with_cache_base(&to_canon, &from_canon, &cache_base)
            } else {
                Vec::new()
            };

            let (files_changed, insertions, deletions) =
                compute_directory_diff_stats_with_excludes(&from_canon, &to_canon, &excludes)?;
            let (raw_diff, diff_truncated) =
                compute_directory_diff_with_excludes(&from_canon, &to_canon, &excludes)?;
            let truncated = diff_truncated || raw_diff.lines().count() > max_lines.max(1);
            let diff_text = if raw_diff.is_empty() {
                String::new()
            } else {
                truncate_diff_preview(raw_diff, max_lines)
            };

            Ok(SnapshotDiffOutput {
                files_changed,
                insertions,
                deletions,
                diff_text,
                truncated,
            })
        })
        .await
        .map_err(|err| {
            WorkspaceError::GitError(format!("shadow snapshot diff task failed: {err}"))
        })?
    }

    async fn delete_snapshot(
        &self,
        primary_root: &Path,
        handle: &SnapshotHandle,
    ) -> Result<(), WorkspaceError> {
        let primary_root = primary_root.to_path_buf();
        let handle = handle.clone();
        let isolator = self.clone();
        tokio::task::spawn_blocking(move || {
            if handle.backend_is_git {
                return Err(WorkspaceError::GitError(
                    "Snapshot handle belongs to the git backend, not the shadow backend"
                        .to_string(),
                ));
            }
            let _ = crate::snapshot_git::validate_snapshot_id(&handle.snapshot_id)?;
            if handle.shadow_path.is_none() {
                return Ok(());
            }
            let Some(snap_path) =
                isolator.resolve_contained_snapshot_path_inner(&primary_root, &handle, true)?
            else {
                return Ok(());
            };
            match fs::symlink_metadata(&snap_path) {
                Ok(meta) => {
                    if meta.file_type().is_dir() {
                        fs::remove_dir_all(&snap_path)?;
                    } else {
                        fs::remove_file(&snap_path)?;
                    }
                }
                Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                Err(err) => return Err(WorkspaceError::Io(err)),
            }
            Ok(())
        })
        .await
        .map_err(|err| {
            WorkspaceError::GitError(format!("shadow snapshot delete task failed: {err}"))
        })?
    }

    fn as_any(&self) -> Option<&dyn std::any::Any> {
        Some(self)
    }
}

#[cfg(test)]
mod tests {
    use super::ShadowCopyIsolator;
    use crate::port::WorkspaceIsolationPort;
    use std::fs;
    use std::sync::Arc;
    use tempfile::TempDir;

    #[test]
    fn env_lookup_seam_isolates_shadow_base_without_mutating_process_env() {
        let temp = TempDir::new().expect("tempdir");
        let ws = temp.path().join("plain-ws");
        let cache_dir = temp.path().join("custom-cache");
        fs::create_dir_all(&ws).expect("mkdir ws");
        fs::write(ws.join("file.txt"), "one\n").expect("write");

        let cache_str = cache_dir.to_string_lossy().into_owned();
        let isolator = ShadowCopyIsolator::with_env_lookup(Arc::new(move |key| match key {
            "GREIN_CACHE_DIR" => Some(cache_str.clone()),
            _ => None,
        }));

        let shadow = isolator
            .open_thread_worktree(&ws, "t-env-seam", None)
            .expect("open shadow");
        let canon_cache = fs::canonicalize(&cache_dir).unwrap_or(cache_dir);
        assert!(shadow.starts_with(canon_cache.join("shadow")));
    }

    #[cfg(unix)]
    #[test]
    fn resolve_contained_snapshot_path_rejects_symlink_expected_dir_and_allows_missing_parent_on_delete(
    ) {
        use crate::port::SnapshotHandle;
        use std::os::unix::fs::symlink;

        let temp = TempDir::new().expect("tempdir");
        let ws = temp.path().join("ws");
        let (real_snaps, real_base, snaps_base) = (temp.path().join("real-snaps"), temp.path().join("real-base"), temp.path().join("snaps-base"));
        fs::create_dir_all(&ws).expect("mkdir ws");
        fs::create_dir_all(&real_snaps).expect("mkdir real snaps");
        fs::create_dir_all(&real_base).expect("mkdir real base");
        symlink(&real_base, &snaps_base).expect("symlink base");
        let isolator = ShadowCopyIsolator::new().with_snapshots_base_dir(&snaps_base);
        let actual_ws = fs::canonicalize(&ws).expect("canon ws");
        let expected_dir = isolator.snapshots_dir_for_workspace(&actual_ws);
        let canon_dir = fs::canonicalize(&real_base).expect("canon").join(expected_dir.strip_prefix(&snaps_base).expect("strip"));
        let missing_handle = SnapshotHandle {
            snapshot_id: "snap-missing".to_string(),
            backend_is_git: false,
            git_ref: None,
            commit_oid: None,
            tree_oid: None,
            shadow_path: Some(canon_dir.join("snap-missing")),
        };
        assert!(isolator
            .resolve_contained_snapshot_path_inner(&actual_ws, &missing_handle, true)
            .expect("missing expected parent allowed for delete")
            .is_none());
        assert!(isolator
            .resolve_contained_snapshot_path(&actual_ws, &missing_handle)
            .is_err());

        fs::create_dir_all(expected_dir.parent().expect("parent")).expect("mkdir parent");
        symlink(&real_snaps, &expected_dir).expect("symlink expected_dir");
        assert!(isolator
            .resolve_contained_snapshot_path_inner(&actual_ws, &missing_handle, true)
            .is_err());
    }
}
