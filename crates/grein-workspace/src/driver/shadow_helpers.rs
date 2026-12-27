use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::allocator::WorkspaceError;
use crate::port::SnapshotHandle;
use crate::worktrees::{path_basename, DiscoveredWorktree};

pub(super) fn resolve_shadow_pair(path: &Path) -> Option<(PathBuf, PathBuf)> {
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

pub(super) fn resolve_primary_dir(path: &Path) -> Option<PathBuf> {
    if let Some((primary, _)) = resolve_shadow_pair(path) {
        return Some(primary);
    }
    if path.is_dir() {
        fs::canonicalize(path).ok()
    } else {
        None
    }
}

pub(super) fn resolve_contained_snapshot_path_inner(
    primary_root: &Path,
    handle: &SnapshotHandle,
    allow_missing_expected_parent: bool,
    snapshots_dir_for_workspace: impl FnOnce(&Path) -> PathBuf,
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
    let actual_primary = resolve_primary_dir(primary_root).unwrap_or_else(|| {
        fs::canonicalize(primary_root).unwrap_or_else(|_| primary_root.to_path_buf())
    });
    let expected_dir = snapshots_dir_for_workspace(&actual_primary);
    if fs::symlink_metadata(&expected_dir).is_ok_and(|meta| meta.file_type().is_symlink()) {
        return Err(WorkspaceError::InvalidPath);
    }
    let canon_anc = |path: &Path| -> Option<PathBuf> {
        let (mut cur, mut tail) = (path, Vec::new());
        loop {
            match fs::canonicalize(cur) {
                Ok(mut c) => {
                    c.extend(tail.into_iter().rev());
                    return Some(c);
                }
                Err(e)
                    if e.kind() == io::ErrorKind::NotFound
                        && !fs::symlink_metadata(cur).is_ok_and(|m| m.file_type().is_symlink()) =>
                {
                    let (p, n) = (cur.parent()?, cur.file_name()?);
                    if p == cur {
                        return None;
                    }
                    tail.push(n);
                    cur = p;
                }
                Err(_) => return None,
            }
        }
    };
    let parent_canon = match fs::canonicalize(snap_parent) {
        Ok(canon) => canon,
        Err(err)
            if allow_missing_expected_parent
                && err.kind() == io::ErrorKind::NotFound
                && canon_anc(snap_parent)
                    .zip(canon_anc(&expected_dir))
                    .is_some_and(|(a, b)| a == b)
                && matches!(fs::symlink_metadata(snap_parent), Err(m) if m.kind() == io::ErrorKind::NotFound) =>
        {
            return Ok(None)
        }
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

pub(super) fn require_real_snapshot_dir(snap_path: &Path) -> Result<PathBuf, WorkspaceError> {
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

pub(super) fn collect_shadow_worktrees(
    shadow_base: &Path,
    repo_root: &Path,
    repo_name: &str,
    count_diff_files: impl Fn(&Path, &Path) -> usize,
) -> Vec<DiscoveredWorktree> {
    let mut entries = Vec::new();
    if let Ok(read_dir) = fs::read_dir(shadow_base) {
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
            let dirty_count = count_diff_files(repo_root, &canon_path);
            entries.push(DiscoveredWorktree {
                repo_root: repo_root.to_path_buf(),
                repo_name: repo_name.to_string(),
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
    entries
}

pub(super) fn sort_discovered_worktrees(
    entries: &mut [DiscoveredWorktree],
    preferred_root: Option<&Path>,
) {
    entries.sort_by(|a, b| {
        (
            preferred_root != Some(a.repo_root.as_path()),
            a.repo_name.to_ascii_lowercase(),
            &a.repo_root,
            !a.is_primary,
            &a.path,
        )
            .cmp(&(
                preferred_root != Some(b.repo_root.as_path()),
                b.repo_name.to_ascii_lowercase(),
                &b.repo_root,
                !b.is_primary,
                &b.path,
            ))
    });
}
