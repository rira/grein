use std::ffi::OsStr;
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

use crate::allocator::WorkspaceError;

fn bytes_to_path_buf(bytes: &[u8]) -> Result<PathBuf, WorkspaceError> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        Ok(PathBuf::from(OsStr::from_bytes(bytes)))
    }
    #[cfg(not(unix))]
    {
        let s = std::str::from_utf8(bytes).map_err(|_| {
            WorkspaceError::GitError("Non-UTF8 path in git diff output".to_string())
        })?;
        Ok(PathBuf::from(s))
    }
}

fn parse_safe_rel_path(bytes: &[u8]) -> Result<PathBuf, WorkspaceError> {
    if bytes.is_empty() || bytes.contains(&0u8) {
        return Err(WorkspaceError::InvalidPath);
    }
    let path = bytes_to_path_buf(bytes)?;
    if path.is_absolute() {
        return Err(WorkspaceError::InvalidPath);
    }
    let mut has_normal = false;
    for component in path.components() {
        match component {
            Component::Normal(part) => {
                if part == OsStr::new(".git") {
                    return Err(WorkspaceError::InvalidPath);
                }
                has_normal = true;
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(WorkspaceError::InvalidPath);
            }
        }
    }
    if !has_normal {
        return Err(WorkspaceError::InvalidPath);
    }
    Ok(path)
}

fn ensure_no_symlink_ancestors(toplevel: &Path, rel_path: &Path) -> Result<(), WorkspaceError> {
    let Some(parent) = rel_path.parent() else {
        return Ok(());
    };
    let mut cur = toplevel.to_path_buf();
    for component in parent.components() {
        cur.push(component);
        match fs::symlink_metadata(&cur) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(WorkspaceError::GitError(format!(
                        "Refusing to traverse symlink ancestor during snapshot restore: {}",
                        cur.display()
                    )));
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => break,
            Err(err) => return Err(WorkspaceError::Io(err)),
        }
    }
    Ok(())
}

const GITLINK_MODE: &str = "160000";

fn parse_raw_header(header_bytes: &[u8]) -> Result<(&str, &str, u8), WorkspaceError> {
    let header = std::str::from_utf8(header_bytes).map_err(|_| {
        WorkspaceError::GitError("Non-UTF8 header in git diff --raw -z output".to_string())
    })?;
    let body = header.strip_prefix(':').ok_or_else(|| {
        WorkspaceError::GitError(format!(
            "Malformed git diff --raw header (missing ':'): {header:?}"
        ))
    })?;
    let mut fields = body.split_ascii_whitespace();
    let (Some(old_mode), Some(new_mode), Some(_old_sha), Some(_new_sha), Some(status)) = (
        fields.next(),
        fields.next(),
        fields.next(),
        fields.next(),
        fields.next(),
    ) else {
        return Err(WorkspaceError::GitError(format!(
            "Malformed git diff --raw header: {header:?}"
        )));
    };
    let kind = status.as_bytes().first().copied().unwrap_or_default();
    Ok((old_mode, new_mode, kind))
}

pub(super) fn parse_diff_raw_z(
    stdout: &[u8],
) -> Result<(Vec<PathBuf>, Vec<PathBuf>), WorkspaceError> {
    let mut delete_paths = Vec::new();
    let mut restore_paths = Vec::new();
    let mut tokens = stdout.split(|&b| b == 0);

    while let Some(header_bytes) = tokens.next() {
        if header_bytes.is_empty() {
            continue;
        }
        let (old_mode, new_mode, kind) = parse_raw_header(header_bytes)?;
        let touches_gitlink = old_mode == GITLINK_MODE || new_mode == GITLINK_MODE;
        match kind {
            b'D' => {
                let raw = tokens.next().ok_or_else(|| {
                    WorkspaceError::GitError("Truncated git diff -z entry for deletion".to_string())
                })?;
                let path = parse_safe_rel_path(raw)?;
                if !touches_gitlink {
                    delete_paths.push(path);
                }
            }
            b'A' | b'M' | b'T' => {
                let raw = tokens.next().ok_or_else(|| {
                    WorkspaceError::GitError("Truncated git diff -z entry for restore".to_string())
                })?;
                let path = parse_safe_rel_path(raw)?;
                if !touches_gitlink {
                    restore_paths.push(path);
                }
            }
            b'R' => {
                let old_raw = tokens.next().ok_or_else(|| {
                    WorkspaceError::GitError("Truncated git diff -z entry for rename".to_string())
                })?;
                let new_raw = tokens.next().ok_or_else(|| {
                    WorkspaceError::GitError("Truncated git diff -z entry for rename".to_string())
                })?;
                let old_path = parse_safe_rel_path(old_raw)?;
                let new_path = parse_safe_rel_path(new_raw)?;
                if !touches_gitlink {
                    delete_paths.push(old_path);
                    restore_paths.push(new_path);
                }
            }
            b'C' => {
                let _src_raw = tokens.next().ok_or_else(|| {
                    WorkspaceError::GitError("Truncated git diff -z entry for copy".to_string())
                })?;
                let new_raw = tokens.next().ok_or_else(|| {
                    WorkspaceError::GitError("Truncated git diff -z entry for copy".to_string())
                })?;
                let new_path = parse_safe_rel_path(new_raw)?;
                if !touches_gitlink {
                    restore_paths.push(new_path);
                }
            }
            _ => {
                let kind_ch = kind as char;
                return Err(WorkspaceError::GitError(format!(
                    "Unsupported git diff --raw status: {kind_ch:?}"
                )));
            }
        }
    }

    Ok((delete_paths, restore_paths))
}

pub(super) fn remove_deleted_path(
    toplevel: &Path,
    rel_path: &Path,
) -> Result<bool, WorkspaceError> {
    ensure_no_symlink_ancestors(toplevel, rel_path)?;
    let abs = toplevel.join(rel_path);
    let removed = match fs::symlink_metadata(&abs) {
        Ok(meta) => {
            if meta.file_type().is_file() || meta.file_type().is_symlink() {
                fs::remove_file(&abs)?;
                true
            } else if meta.file_type().is_dir() {
                fs::remove_dir(&abs).is_ok()
            } else {
                false
            }
        }
        Err(err) if err.kind() == ErrorKind::NotFound => false,
        Err(err) => return Err(WorkspaceError::Io(err)),
    };

    if removed {
        let mut cur = abs.parent();
        while let Some(dir) = cur {
            if dir == toplevel {
                break;
            }
            // Stop at the first non-empty directory so gitignored subtrees remain intact.
            if fs::remove_dir(dir).is_err() {
                break;
            }
            cur = dir.parent();
        }
    }

    Ok(removed)
}

pub(super) fn clear_restore_blocker(
    toplevel: &Path,
    rel_path: &Path,
) -> Result<(), WorkspaceError> {
    ensure_no_symlink_ancestors(toplevel, rel_path)?;
    let abs = toplevel.join(rel_path);
    match fs::symlink_metadata(&abs) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                fs::remove_file(&abs)?;
            } else if meta.file_type().is_dir() {
                fs::remove_dir_all(&abs)?;
            }
        }
        Err(err) if err.kind() == ErrorKind::NotFound => {}
        Err(err) => return Err(WorkspaceError::Io(err)),
    }
    Ok(())
}
