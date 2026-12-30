use std::collections::VecDeque;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use crate::error::{CoreError, Result};
use crate::paths::{
    data_base_dir, has_explicit_final_dir_segment, non_empty_trimmed, resolve_data_base_from_env,
    worktrees_dir_for_repo_with_base,
};

const MAX_SYMLINK_HOPS: usize = 40;

const FORBIDDEN_BARE_ROOTS: &[&str] = &[
    "/",
    "/tmp",
    "/private/tmp",
    "/var",
    "/private/var",
    "/var/tmp",
    "/private/var/tmp",
    "/home",
    "/Users",
];

const FORBIDDEN_SYSTEM_TREES: &[&str] = &[
    "/bin",
    "/sbin",
    "/usr",
    "/etc",
    "/private/etc",
    "/proc",
    "/sys",
    "/dev",
    "/boot",
    "/lib",
    "/lib64",
    "/run",
    "/System",
    "/Library",
    "/Applications",
    "/nix/store",
];

#[must_use]
pub fn expand_tilde_with_home(raw: &str, home: Option<&str>) -> PathBuf {
    let trimmed = raw.trim();
    let Some(home_dir) = non_empty_trimmed(home) else {
        return PathBuf::from(trimmed);
    };
    if trimmed == "~" {
        return PathBuf::from(home_dir);
    }
    if let Some(rest) = trimmed
        .strip_prefix("~/")
        .or_else(|| trimmed.strip_prefix("~\\"))
    {
        let stripped = rest.trim_start_matches(['/', '\\']);
        if stripped.is_empty() {
            return PathBuf::from(home_dir);
        }
        return PathBuf::from(home_dir).join(stripped);
    }
    PathBuf::from(trimmed)
}

#[must_use]
pub fn expand_tilde(raw: &str) -> PathBuf {
    let home = std::env::var("HOME").ok();
    expand_tilde_with_home(raw, home.as_deref())
}

#[must_use]
pub fn resolve_default_worktrees_base_from_env(
    grein_data: Option<&str>,
    xdg_data: Option<&str>,
    home: Option<&str>,
) -> PathBuf {
    resolve_data_base_from_env(grein_data, xdg_data, home).join("worktrees")
}

#[must_use]
pub fn default_worktrees_base_dir() -> PathBuf {
    data_base_dir().join("worktrees")
}

#[must_use]
pub fn resolve_worktrees_base_from_env(
    grein_worktree_dir: Option<&str>,
    grein_data: Option<&str>,
    xdg_data: Option<&str>,
    home: Option<&str>,
) -> PathBuf {
    if let Some(dir) = non_empty_trimmed(grein_worktree_dir) {
        return expand_tilde_with_home(dir, home);
    }
    resolve_default_worktrees_base_from_env(grein_data, xdg_data, home)
}

fn contains_forbidden_control_bytes(path: &Path) -> bool {
    #[cfg(unix)]
    let bytes = {
        use std::os::unix::ffi::OsStrExt;
        path.as_os_str().as_bytes()
    };
    #[cfg(not(unix))]
    let owned = path.to_string_lossy();
    #[cfg(not(unix))]
    let bytes = owned.as_bytes();

    bytes
        .iter()
        .any(|&b| b == b'\0' || b == b'\r' || b == b'\n')
}

fn contains_parent_dir_segment(raw: &str) -> bool {
    raw.split(['/', '\\']).any(|seg| seg == "..")
        || Path::new(raw)
            .components()
            .any(|c| matches!(c, Component::ParentDir))
}

fn contains_git_component(path: &Path) -> bool {
    path.components().any(|component| match component {
        Component::Normal(seg) => seg.to_str().is_some_and(|s| s.eq_ignore_ascii_case(".git")),
        _ => false,
    })
}

enum PathStep {
    Root,
    Prefix(OsString),
    Cur,
    Parent,
    Normal(OsString),
}

fn push_path_steps_front(pending: &mut VecDeque<PathStep>, path: &Path) {
    let steps: Vec<PathStep> = path
        .components()
        .map(|component| match component {
            Component::Prefix(prefix) => PathStep::Prefix(prefix.as_os_str().to_os_string()),
            Component::RootDir => PathStep::Root,
            Component::CurDir => PathStep::Cur,
            Component::ParentDir => PathStep::Parent,
            Component::Normal(seg) => PathStep::Normal(seg.to_os_string()),
        })
        .collect();
    for step in steps.into_iter().rev() {
        pending.push_front(step);
    }
}

fn expand_symlink_into_pending(
    candidate: &Path,
    hops: &mut usize,
    pending: &mut VecDeque<PathStep>,
) -> Result<()> {
    *hops += 1;
    if *hops > MAX_SYMLINK_HOPS {
        return Err(CoreError::Validation(format!(
            "worktree root '{}' exceeded symlink resolution depth limit",
            candidate.display()
        )));
    }
    let link_target = fs::read_link(candidate).map_err(|err| {
        CoreError::Validation(format!(
            "worktree root symlink '{}' could not be read: {err}",
            candidate.display()
        ))
    })?;
    push_path_steps_front(pending, &link_target);
    Ok(())
}

fn step_normal_segment(
    original: &Path,
    seg: &std::ffi::OsStr,
    resolved: &mut PathBuf,
    missing_depth: &mut usize,
    hops: &mut usize,
    pending: &mut VecDeque<PathStep>,
) -> Result<()> {
    let candidate = resolved.join(seg);
    if *missing_depth > 0 {
        *resolved = candidate;
        *missing_depth += 1;
        return Ok(());
    }
    match fs::symlink_metadata(&candidate) {
        Ok(meta) if meta.file_type().is_symlink() => {
            expand_symlink_into_pending(&candidate, hops, pending)
        }
        Ok(meta) if meta.file_type().is_dir() => {
            *resolved = candidate;
            Ok(())
        }
        Ok(_) => Err(CoreError::Validation(format!(
            "worktree root '{}' resolves to or traverses a non-directory",
            original.display()
        ))),
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            let canon_prefix = fs::canonicalize(&*resolved).map_err(|canon_err| {
                CoreError::Validation(format!(
                    "failed to canonicalize worktree root ancestor '{}': {canon_err}",
                    resolved.display()
                ))
            })?;
            *resolved = canon_prefix.join(seg);
            *missing_depth = 1;
            Ok(())
        }
        Err(err) => Err(CoreError::Validation(format!(
            "worktree root path '{}' is not a valid directory path: {err}",
            original.display()
        ))),
    }
}

fn resolve_canonical_path(path: &Path) -> Result<PathBuf> {
    let mut pending = VecDeque::new();
    push_path_steps_front(&mut pending, path);
    let mut resolved = PathBuf::new();
    let mut missing_depth = 0usize;
    let mut hops = 0usize;

    while let Some(step) = pending.pop_front() {
        match step {
            PathStep::Prefix(prefix) => {
                resolved.clear();
                resolved.push(prefix);
                missing_depth = 0;
            }
            PathStep::Root => {
                if !matches!(resolved.components().next(), Some(Component::Prefix(_))) {
                    resolved.clear();
                }
                resolved.push(Path::new("/"));
                missing_depth = 0;
            }
            PathStep::Cur => {}
            PathStep::Parent => {
                if missing_depth > 0 {
                    return Err(CoreError::Validation(format!(
                        "worktree root '{}' traverses '..' across a nonexistent directory",
                        path.display()
                    )));
                }
                if resolved.parent().is_some() {
                    resolved.pop();
                }
            }
            PathStep::Normal(seg) => {
                step_normal_segment(
                    path,
                    &seg,
                    &mut resolved,
                    &mut missing_depth,
                    &mut hops,
                    &mut pending,
                )?;
            }
        }
    }

    if missing_depth == 0 && !resolved.as_os_str().is_empty() {
        resolved = fs::canonicalize(&resolved).map_err(|err| {
            CoreError::Validation(format!(
                "failed to canonicalize worktree root '{}': {err}",
                resolved.display()
            ))
        })?;
    }

    Ok(resolved)
}

fn check_forbidden_locations(path: &Path, home: Option<&Path>) -> Result<()> {
    if contains_git_component(path) {
        return Err(CoreError::Validation(format!(
            "worktree root '{}' cannot contain a '.git' path component",
            path.display()
        )));
    }
    for root in FORBIDDEN_BARE_ROOTS {
        if path == Path::new(root) {
            return Err(CoreError::Validation(format!(
                "worktree root '{}' cannot be a bare shared or user root directory",
                path.display()
            )));
        }
    }
    if let Some(home_dir) = home {
        if path == home_dir {
            return Err(CoreError::Validation(format!(
                "worktree root '{}' cannot be bare HOME directory; use a subdirectory",
                path.display()
            )));
        }
        if let Ok(canon_home) = fs::canonicalize(home_dir) {
            if path == canon_home {
                return Err(CoreError::Validation(format!(
                    "worktree root '{}' cannot resolve to bare HOME directory; use a subdirectory",
                    path.display()
                )));
            }
        }
    }
    for sys_tree in FORBIDDEN_SYSTEM_TREES {
        let forbidden = Path::new(sys_tree);
        if path == forbidden || path.starts_with(forbidden) {
            return Err(CoreError::Validation(format!(
                "worktree root '{}' cannot point inside system directory '{}'",
                path.display(),
                sys_tree
            )));
        }
    }
    Ok(())
}

fn expand_candidate_with_home(raw: &str, home: Option<&Path>) -> Result<PathBuf> {
    if raw == "~" || raw.starts_with("~/") || raw.starts_with("~\\") {
        let Some(home_path) = home.filter(|p| !p.as_os_str().is_empty()) else {
            return Err(CoreError::Validation(
                "worktree root uses '~' expansion but HOME is not set".to_string(),
            ));
        };
        let Some(home_str) = home_path.to_str() else {
            return Err(CoreError::Validation(
                "HOME directory path is not valid UTF-8".to_string(),
            ));
        };
        if contains_forbidden_control_bytes(home_path) || contains_parent_dir_segment(home_str) {
            return Err(CoreError::Validation(
                "HOME directory path is not valid for '~' expansion".to_string(),
            ));
        }
        return Ok(expand_tilde_with_home(raw, Some(home_str)));
    }
    Ok(PathBuf::from(raw))
}

pub fn validate_worktree_root_dir_with_home(
    candidate: &Path,
    home: Option<&Path>,
) -> Result<PathBuf> {
    if contains_forbidden_control_bytes(candidate) {
        return Err(CoreError::Validation(
            "worktree root path cannot contain NUL or newline characters".to_string(),
        ));
    }
    let Some(raw) = candidate.to_str() else {
        return Err(CoreError::Validation(
            "worktree root path must be valid UTF-8".to_string(),
        ));
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(CoreError::Validation(
            "worktree root path cannot be empty".to_string(),
        ));
    }
    if contains_parent_dir_segment(trimmed) {
        return Err(CoreError::Validation(format!(
            "worktree root '{}' cannot contain '..' path traversal segments",
            trimmed
        )));
    }

    let expanded = expand_candidate_with_home(trimmed, home)?;
    if !expanded.is_absolute() {
        return Err(CoreError::Validation(format!(
            "worktree root '{}' must be an absolute path",
            trimmed
        )));
    }
    if !has_explicit_final_dir_segment(&expanded) {
        return Err(CoreError::Validation(format!(
            "worktree root '{}' must end with an explicit directory name",
            trimmed
        )));
    }
    check_forbidden_locations(&expanded, home)?;

    let resolved = resolve_canonical_path(&expanded)?;
    check_forbidden_locations(&resolved, home)?;
    Ok(resolved)
}

pub fn validate_worktree_root_dir(candidate: &Path) -> Result<PathBuf> {
    let home = std::env::var("HOME")
        .ok()
        .filter(|h| !h.trim().is_empty())
        .map(PathBuf::from);
    validate_worktree_root_dir_with_home(candidate, home.as_deref())
}

fn canonicalize_repo_root(primary_repo_root: &Path) -> PathBuf {
    fs::canonicalize(primary_repo_root)
        .or_else(|_| resolve_canonical_path(primary_repo_root))
        .unwrap_or_else(|_| primary_repo_root.to_path_buf())
}

pub fn validate_worktree_root_for_repo_with_home(
    candidate: &Path,
    primary_repo_root: &Path,
    home: Option<&Path>,
) -> Result<PathBuf> {
    let resolved_root = validate_worktree_root_dir_with_home(candidate, home)?;
    let canon_repo = canonicalize_repo_root(primary_repo_root);

    if resolved_root == canon_repo || resolved_root.starts_with(&canon_repo) {
        return Err(CoreError::Validation(format!(
            "worktree root '{}' cannot equal or be nested inside repository '{}'",
            resolved_root.display(),
            canon_repo.display()
        )));
    }

    let repo_wt_dir = worktrees_dir_for_repo_with_base(&resolved_root, &canon_repo);
    let resolved_repo_wt_dir = resolve_canonical_path(&repo_wt_dir)?;
    check_forbidden_locations(&resolved_repo_wt_dir, home)?;
    if resolved_repo_wt_dir == canon_repo
        || resolved_repo_wt_dir.starts_with(&canon_repo)
        || canon_repo.starts_with(&resolved_repo_wt_dir)
    {
        return Err(CoreError::Validation(format!(
            "computed repository worktree directory '{}' overlaps repository '{}'",
            resolved_repo_wt_dir.display(),
            canon_repo.display()
        )));
    }

    Ok(resolved_root)
}

pub fn validate_worktree_root_for_repo(
    candidate: &Path,
    primary_repo_root: &Path,
) -> Result<PathBuf> {
    let home = std::env::var("HOME")
        .ok()
        .filter(|h| !h.trim().is_empty())
        .map(PathBuf::from);
    validate_worktree_root_for_repo_with_home(candidate, primary_repo_root, home.as_deref())
}

pub fn canonical_repo_root_key(primary_repo_root: &Path) -> Result<String> {
    let canon = canonicalize_repo_root(primary_repo_root);
    canon.to_str().map(str::to_string).ok_or_else(|| {
        CoreError::Validation("repository root path must be valid UTF-8".to_string())
    })
}

pub(crate) fn repo_key_matches_canonical(stored_key: &str, canonical_repo: &Path) -> bool {
    let trimmed = stored_key.trim();
    if trimmed.is_empty() {
        return false;
    }
    let expanded = expand_tilde(trimmed);
    if expanded == canonical_repo {
        return true;
    }
    canonicalize_repo_root(&expanded) == canonical_repo
}
