use std::ffi::OsStr;
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

use crate::allocator::WorkspaceError;
use crate::patch_apply::{
    capture_worktree_tree, create_worktree_at_ref, git_stderr_or_status, parse_numstat_with_files,
    resolve_git_ref_oid, run_git_capture, validate_git_ref,
};
use crate::port::{
    AllocatedWorktree, CapturedSnapshot, SnapshotDiffOutput, SnapshotHandle, SnapshotRestoreStats,
};
use crate::worktrees::{
    current_branch_name, resolve_head_commit, resolve_primary_repo_root, resolve_worktree_toplevel,
    truncate_diff_preview,
};

const SNAPSHOT_REF_PREFIX: &str = "refs/grein/snapshots/";
const MAX_SNAPSHOT_ID_LEN: usize = 128;
const CHECKOUT_INDEX_BATCH_SIZE: usize = 200;

pub(crate) fn validate_snapshot_id(snapshot_id: &str) -> Result<&str, WorkspaceError> {
    if snapshot_id.is_empty()
        || snapshot_id.len() > MAX_SNAPSHOT_ID_LEN
        || snapshot_id.starts_with('-')
        || !snapshot_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(WorkspaceError::GitError(format!(
            "Invalid snapshot id: {snapshot_id:?}"
        )));
    }
    Ok(snapshot_id)
}

fn require_worktree_toplevel(worktree_dir: &Path) -> Result<PathBuf, WorkspaceError> {
    if !worktree_dir.is_dir() {
        return Err(WorkspaceError::GitError(format!(
            "Worktree directory not found: {}",
            worktree_dir.display()
        )));
    }
    resolve_worktree_toplevel(worktree_dir).ok_or_else(|| {
        WorkspaceError::GitError(format!("Not a git worktree: {}", worktree_dir.display()))
    })
}

fn resolve_handle_tree_oid(
    repo_dir: &Path,
    handle: &SnapshotHandle,
) -> Result<String, WorkspaceError> {
    if !handle.backend_is_git {
        return Err(WorkspaceError::GitError(
            "Snapshot handle does not belong to the git backend".to_string(),
        ));
    }
    let raw_target = handle
        .tree_oid
        .as_deref()
        .filter(|s| !s.is_empty())
        .or_else(|| handle.commit_oid.as_deref().filter(|s| !s.is_empty()))
        .or_else(|| handle.git_ref.as_deref().filter(|s| !s.is_empty()))
        .ok_or_else(|| {
            WorkspaceError::GitError(
                "Git snapshot handle has no tree_oid, commit_oid, or git_ref".to_string(),
            )
        })?;
    let valid = validate_git_ref(raw_target)?;
    resolve_git_ref_oid(repo_dir, &format!("{valid}^{{tree}}"))
}

fn empty_tree_oid(repo_dir: &Path) -> Result<String, WorkspaceError> {
    let out = run_git_capture(
        repo_dir,
        &[
            OsStr::new("hash-object"),
            OsStr::new("-t"),
            OsStr::new("tree"),
            OsStr::new("/dev/null"),
        ],
        &[],
        true,
    )?;
    if !out.status.success() {
        return Err(WorkspaceError::GitError(git_stderr_or_status(
            &out,
            "git hash-object",
        )));
    }
    let oid = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if oid.is_empty() {
        return Err(WorkspaceError::GitError(
            "git hash-object returned an empty tree id".to_string(),
        ));
    }
    Ok(oid)
}

fn diff_numstat_between(
    repo_dir: &Path,
    from_oid: &str,
    to_oid: &str,
) -> Result<(usize, usize, usize), WorkspaceError> {
    let out = run_git_capture(
        repo_dir,
        &[
            OsStr::new("-c"),
            OsStr::new("core.quotePath=false"),
            OsStr::new("diff"),
            OsStr::new("--no-ext-diff"),
            OsStr::new("--no-textconv"),
            OsStr::new("--numstat"),
            OsStr::new(from_oid),
            OsStr::new(to_oid),
            OsStr::new("--"),
        ],
        &[],
        true,
    )?;
    if !out.status.success() {
        return Err(WorkspaceError::GitError(git_stderr_or_status(
            &out,
            "git diff --numstat",
        )));
    }
    if out.stdout_truncated {
        return Err(WorkspaceError::GitError(
            "git diff --numstat output truncated".to_string(),
        ));
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    Ok(parse_numstat_with_files(&stdout))
}

fn bytes_to_path_buf(bytes: &[u8]) -> Result<PathBuf, WorkspaceError> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        Ok(PathBuf::from(OsStr::from_bytes(bytes)))
    }
    #[cfg(not(unix))]
    {
        let s = std::str::from_utf8(bytes)
            .map_err(|_| WorkspaceError::GitError("Non-UTF8 path in git diff output".to_string()))?;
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

fn parse_diff_name_status_z(stdout: &[u8]) -> Result<(Vec<PathBuf>, Vec<PathBuf>), WorkspaceError> {
    let mut delete_paths = Vec::new();
    let mut restore_paths = Vec::new();
    let mut tokens = stdout.split(|&b| b == 0);

    while let Some(status_bytes) = tokens.next() {
        if status_bytes.is_empty() {
            continue;
        }
        let status = std::str::from_utf8(status_bytes).map_err(|_| {
            WorkspaceError::GitError("Non-UTF8 status token in git diff -z output".to_string())
        })?;
        let kind = status.as_bytes().first().copied().unwrap_or_default();
        match kind {
            b'D' => {
                let raw = tokens.next().ok_or_else(|| {
                    WorkspaceError::GitError("Truncated git diff -z entry for deletion".to_string())
                })?;
                delete_paths.push(parse_safe_rel_path(raw)?);
            }
            b'A' | b'M' | b'T' => {
                let raw = tokens.next().ok_or_else(|| {
                    WorkspaceError::GitError("Truncated git diff -z entry for restore".to_string())
                })?;
                restore_paths.push(parse_safe_rel_path(raw)?);
            }
            b'R' => {
                let old_raw = tokens.next().ok_or_else(|| {
                    WorkspaceError::GitError("Truncated git diff -z entry for rename".to_string())
                })?;
                let new_raw = tokens.next().ok_or_else(|| {
                    WorkspaceError::GitError("Truncated git diff -z entry for rename".to_string())
                })?;
                delete_paths.push(parse_safe_rel_path(old_raw)?);
                restore_paths.push(parse_safe_rel_path(new_raw)?);
            }
            b'C' => {
                let _src_raw = tokens.next().ok_or_else(|| {
                    WorkspaceError::GitError("Truncated git diff -z entry for copy".to_string())
                })?;
                let new_raw = tokens.next().ok_or_else(|| {
                    WorkspaceError::GitError("Truncated git diff -z entry for copy".to_string())
                })?;
                restore_paths.push(parse_safe_rel_path(new_raw)?);
            }
            _ => {
                return Err(WorkspaceError::GitError(format!(
                    "Unsupported git diff --name-status entry: {status:?}"
                )));
            }
        }
    }

    Ok((delete_paths, restore_paths))
}

fn remove_deleted_path(toplevel: &Path, rel_path: &Path) -> Result<bool, WorkspaceError> {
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

fn clear_restore_blocker(toplevel: &Path, rel_path: &Path) -> Result<(), WorkspaceError> {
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

fn reconcile_real_index(toplevel: &Path) -> Result<(), WorkspaceError> {
    if resolve_head_commit(toplevel).is_some() {
        let out = run_git_capture(
            toplevel,
            &[
                OsStr::new("reset"),
                OsStr::new("--mixed"),
                OsStr::new("--quiet"),
                OsStr::new("HEAD"),
            ],
            &[],
            false,
        )?;
        if !out.status.success() {
            return Err(WorkspaceError::GitError(git_stderr_or_status(
                &out,
                "git reset --mixed --quiet HEAD",
            )));
        }
    } else {
        let out = run_git_capture(
            toplevel,
            &[OsStr::new("read-tree"), OsStr::new("--empty")],
            &[],
            false,
        )?;
        if !out.status.success() {
            return Err(WorkspaceError::GitError(git_stderr_or_status(
                &out,
                "git read-tree --empty",
            )));
        }
    }
    Ok(())
}

pub(crate) fn capture_git_snapshot(
    worktree_dir: &Path,
    snapshot_id: &str,
) -> Result<CapturedSnapshot, WorkspaceError> {
    let snapshot_id = validate_snapshot_id(snapshot_id)?;
    let toplevel = require_worktree_toplevel(worktree_dir)?;
    let primary_root = resolve_primary_repo_root(&toplevel).unwrap_or_else(|| toplevel.clone());

    let tree_oid = capture_worktree_tree(&toplevel)?;
    let base_head_oid = resolve_head_commit(&toplevel);
    let base_branch = current_branch_name(&toplevel);

    let commit_msg = format!("grein snapshot {snapshot_id}");
    let mut commit_args = vec![OsStr::new("commit-tree"), OsStr::new(&tree_oid)];
    if let Some(ref head) = base_head_oid {
        commit_args.push(OsStr::new("-p"));
        commit_args.push(OsStr::new(head));
    }
    commit_args.push(OsStr::new("-m"));
    commit_args.push(OsStr::new(&commit_msg));

    let identity_env = [
        ("GIT_AUTHOR_NAME", OsStr::new("grein")),
        ("GIT_AUTHOR_EMAIL", OsStr::new("grein@local")),
        ("GIT_COMMITTER_NAME", OsStr::new("grein")),
        ("GIT_COMMITTER_EMAIL", OsStr::new("grein@local")),
    ];
    let commit_out = run_git_capture(&toplevel, &commit_args, &identity_env, false)?;
    if !commit_out.status.success() {
        return Err(WorkspaceError::GitError(git_stderr_or_status(
            &commit_out,
            "git commit-tree",
        )));
    }
    let commit_oid = String::from_utf8_lossy(&commit_out.stdout).trim().to_string();
    if commit_oid.is_empty() {
        return Err(WorkspaceError::GitError(
            "git commit-tree returned an empty commit id".to_string(),
        ));
    }

    let git_ref = format!("{SNAPSHOT_REF_PREFIX}{snapshot_id}");
    let ref_out = run_git_capture(
        &primary_root,
        &[
            OsStr::new("update-ref"),
            OsStr::new("--"),
            OsStr::new(&git_ref),
            OsStr::new(&commit_oid),
        ],
        &[],
        false,
    )?;
    if !ref_out.status.success() {
        return Err(WorkspaceError::GitError(git_stderr_or_status(
            &ref_out,
            "git update-ref",
        )));
    }

    let stats_base = match base_head_oid.as_deref() {
        Some(head) => head.to_string(),
        None => empty_tree_oid(&toplevel)?,
    };
    let (files_changed, insertions, deletions) =
        diff_numstat_between(&toplevel, &stats_base, &tree_oid)?;

    Ok(CapturedSnapshot {
        handle: SnapshotHandle {
            snapshot_id: snapshot_id.to_string(),
            backend_is_git: true,
            git_ref: Some(git_ref),
            commit_oid: Some(commit_oid),
            tree_oid: Some(tree_oid),
            shadow_path: None,
        },
        base_head_oid,
        base_branch,
        files_changed,
        insertions,
        deletions,
    })
}

pub(crate) fn restore_git_snapshot_in_place(
    worktree_dir: &Path,
    handle: &SnapshotHandle,
) -> Result<SnapshotRestoreStats, WorkspaceError> {
    let toplevel = require_worktree_toplevel(worktree_dir)?;
    let target_tree_oid = resolve_handle_tree_oid(&toplevel, handle)?;
    let current_tree_oid = capture_worktree_tree(&toplevel)?;

    if current_tree_oid == target_tree_oid {
        return Ok(SnapshotRestoreStats {
            files_restored: 0,
            files_removed: 0,
            was_noop: true,
        });
    }

    let diff_out = run_git_capture(
        &toplevel,
        &[
            OsStr::new("-c"),
            OsStr::new("core.quotePath=false"),
            OsStr::new("-c"),
            OsStr::new("diff.renames=false"),
            OsStr::new("diff"),
            OsStr::new("--no-renames"),
            OsStr::new("--name-status"),
            OsStr::new("-z"),
            OsStr::new(&current_tree_oid),
            OsStr::new(&target_tree_oid),
            OsStr::new("--"),
        ],
        &[],
        true,
    )?;
    if !diff_out.status.success() {
        return Err(WorkspaceError::GitError(git_stderr_or_status(
            &diff_out,
            "git diff --name-status",
        )));
    }
    if diff_out.stdout_truncated {
        return Err(WorkspaceError::GitError(
            "git diff --name-status output truncated".to_string(),
        ));
    }

    let (delete_paths, restore_paths) = parse_diff_name_status_z(&diff_out.stdout)?;

    let mut files_removed = 0usize;
    for rel in &delete_paths {
        if remove_deleted_path(&toplevel, rel)? {
            files_removed = files_removed.saturating_add(1);
        }
    }

    if !restore_paths.is_empty() {
        for rel in &restore_paths {
            clear_restore_blocker(&toplevel, rel)?;
        }

        let tmp_dir = tempfile::tempdir()?;
        let tmp_index = tmp_dir.path().join("index");
        let index_env = [("GIT_INDEX_FILE", tmp_index.as_os_str())];

        let read_out = run_git_capture(
            &toplevel,
            &[OsStr::new("read-tree"), OsStr::new(&target_tree_oid)],
            &index_env,
            false,
        )?;
        if !read_out.status.success() {
            return Err(WorkspaceError::GitError(git_stderr_or_status(
                &read_out,
                "git read-tree",
            )));
        }

        for chunk in restore_paths.chunks(CHECKOUT_INDEX_BATCH_SIZE) {
            let mut args = Vec::with_capacity(5 + chunk.len());
            args.push(OsStr::new("-c"));
            args.push(OsStr::new("core.quotePath=false"));
            args.push(OsStr::new("checkout-index"));
            args.push(OsStr::new("-f"));
            args.push(OsStr::new("--"));
            for path in chunk {
                args.push(path.as_os_str());
            }
            let co_out = run_git_capture(&toplevel, &args, &index_env, false)?;
            if !co_out.status.success() {
                return Err(WorkspaceError::GitError(git_stderr_or_status(
                    &co_out,
                    "git checkout-index",
                )));
            }
        }
    }

    reconcile_real_index(&toplevel)?;

    Ok(SnapshotRestoreStats {
        files_restored: restore_paths.len(),
        files_removed,
        was_noop: false,
    })
}

pub(crate) fn fork_git_worktree_from_snapshot(
    worktrees_base_dir: &Path,
    primary_root: &Path,
    handle: &SnapshotHandle,
    slug: &str,
    branch_name: &str,
) -> Result<AllocatedWorktree, WorkspaceError> {
    if !handle.backend_is_git {
        return Err(WorkspaceError::GitError(
            "Snapshot handle does not belong to the git backend".to_string(),
        ));
    }
    let base_ref = handle
        .git_ref
        .as_deref()
        .filter(|s| !s.is_empty())
        .or_else(|| handle.commit_oid.as_deref().filter(|s| !s.is_empty()))
        .ok_or_else(|| {
            WorkspaceError::GitError(
                "Git snapshot handle has neither git_ref nor commit_oid".to_string(),
            )
        })?;
    create_worktree_at_ref(
        worktrees_base_dir,
        primary_root,
        slug,
        branch_name,
        Some(base_ref),
    )
}

pub(crate) fn diff_git_snapshots(
    worktree_dir: &Path,
    from: &SnapshotHandle,
    to: Option<&SnapshotHandle>,
    max_lines: usize,
) -> Result<SnapshotDiffOutput, WorkspaceError> {
    if !from.backend_is_git || to.is_some_and(|t| !t.backend_is_git) {
        return Err(WorkspaceError::GitError(
            "Snapshot handle does not belong to the git backend".to_string(),
        ));
    }
    let toplevel = require_worktree_toplevel(worktree_dir)?;
    let from_oid = resolve_handle_tree_oid(&toplevel, from)?;
    let to_oid = match to {
        Some(target) => resolve_handle_tree_oid(&toplevel, target)?,
        None => capture_worktree_tree(&toplevel)?,
    };

    let (files_changed, insertions, deletions) =
        diff_numstat_between(&toplevel, &from_oid, &to_oid)?;

    let diff_out = run_git_capture(
        &toplevel,
        &[
            OsStr::new("-c"),
            OsStr::new("core.quotePath=false"),
            OsStr::new("diff"),
            OsStr::new("--no-ext-diff"),
            OsStr::new("--no-textconv"),
            OsStr::new("--no-color"),
            OsStr::new(&from_oid),
            OsStr::new(&to_oid),
            OsStr::new("--"),
        ],
        &[],
        true,
    )?;
    if !diff_out.status.success() {
        return Err(WorkspaceError::GitError(git_stderr_or_status(
            &diff_out,
            "git diff",
        )));
    }

    let raw_diff = String::from_utf8_lossy(&diff_out.stdout).into_owned();
    let truncated = diff_out.stdout_truncated || raw_diff.lines().count() > max_lines.max(1);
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
}

fn validate_snapshot_ref(raw_ref: &str) -> Result<&str, WorkspaceError> {
    let git_ref = validate_git_ref(raw_ref)?;
    let Some(suffix) = git_ref.strip_prefix(SNAPSHOT_REF_PREFIX) else {
        return Err(WorkspaceError::GitError(format!(
            "Refusing to delete non-snapshot ref: {git_ref}"
        )));
    };
    validate_snapshot_id(suffix)?;
    Ok(git_ref)
}

fn kill_update_ref_child(child: &mut std::process::Child) {
    use wait_timeout::ChildExt;

    #[cfg(unix)]
    if let Ok(pid) = libc::pid_t::try_from(child.id()) {
        if pid > 1 {
            // SAFETY: `child` was spawned with `cmd.process_group(0)`, making `pid`
            // its own process group leader. Checking `pid > 1` prevents targeting
            // process group 0 or all processes (-1), and `child` has not been reaped yet.
            unsafe {
                libc::kill(-pid, libc::SIGKILL);
            }
        }
    }
    let _ = child.kill();
    let _ = child.wait_timeout(std::time::Duration::from_millis(500));
}

fn run_git_update_ref_stdin(actual_primary: &Path, stdin_payload: Vec<u8>) -> Result<(), WorkspaceError> {
    use std::io::{Read, Write};
    use std::process::{Command, Stdio};
    use std::sync::mpsc;
    use std::time::Duration;
    use wait_timeout::ChildExt;

    let mut cmd = Command::new("git");
    cmd.arg("-C")
        .arg(actual_primary)
        .args(["update-ref", "--stdin", "-z"])
        .env("LC_ALL", "C")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    crate::process_runner::scrub_git_env(&mut cmd);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }

    let mut child = cmd.spawn().map_err(WorkspaceError::Io)?;
    let (stderr_tx, stderr_rx) = mpsc::sync_channel(1);
    let stderr_pipe = child.stderr.take();
    std::thread::spawn(move || {
        let res = (|| -> std::io::Result<Vec<u8>> {
            let mut buf = Vec::new();
            if let Some(err_reader) = stderr_pipe {
                err_reader.take(64 * 1024).read_to_end(&mut buf)?;
            }
            Ok(buf)
        })();
        let _ = stderr_tx.send(res);
    });
    let (stdin_tx, stdin_rx) = mpsc::sync_channel(1);
    let stdin_pipe = child.stdin.take();
    std::thread::spawn(move || {
        let res = (|| -> std::io::Result<()> {
            if let Some(mut stdin) = stdin_pipe {
                if let Err(err) = stdin.write_all(&stdin_payload) {
                    if err.kind() != ErrorKind::BrokenPipe {
                        return Err(err);
                    }
                }
            }
            Ok(())
        })();
        let _ = stdin_tx.send(res);
    });

    let wait_result = child.wait_timeout(Duration::from_secs(30));
    let status = match wait_result {
        Ok(Some(status)) => status,
        Ok(None) => {
            kill_update_ref_child(&mut child);
            let _ = stdin_rx.recv_timeout(Duration::from_millis(100));
            let _ = stderr_rx.recv_timeout(Duration::from_millis(100));
            return Err(WorkspaceError::GitError(
                "git update-ref --stdin timed out after 30000ms".to_string(),
            ));
        }
        Err(err) => {
            kill_update_ref_child(&mut child);
            let _ = stdin_rx.recv_timeout(Duration::from_millis(100));
            let _ = stderr_rx.recv_timeout(Duration::from_millis(100));
            return Err(WorkspaceError::Io(err));
        }
    };
    let drain_deadline = std::time::Instant::now() + Duration::from_millis(250);
    let stdin_res = match stdin_rx.recv_timeout(drain_deadline.saturating_duration_since(std::time::Instant::now())) {
        Ok(res) => res,
        Err(mpsc::RecvTimeoutError::Timeout) => Err(std::io::Error::new(
            ErrorKind::TimedOut,
            "git update-ref stdin writer did not finish before drain timeout",
        )),
        Err(mpsc::RecvTimeoutError::Disconnected) => Err(std::io::Error::new(
            ErrorKind::BrokenPipe,
            "git update-ref stdin writer thread exited unexpectedly",
        )),
    };
    let (stderr_bytes, stderr_drain_note) = match stderr_rx.recv_timeout(drain_deadline.saturating_duration_since(std::time::Instant::now())) {
        Ok(Ok(bytes)) => (bytes, None),
        Ok(Err(err)) => return Err(WorkspaceError::Io(err)),
        Err(mpsc::RecvTimeoutError::Timeout) => (Vec::new(), Some("stderr drain timed out")),
        Err(mpsc::RecvTimeoutError::Disconnected) => (Vec::new(), Some("stderr drain disconnected")),
    };
    if !status.success() {
        let stderr = String::from_utf8_lossy(&stderr_bytes).trim().to_string();
        let mut msg = if stderr.is_empty() {
            format!("git update-ref --stdin failed with status {status}")
        } else {
            stderr
        };
        if let Err(err) = &stdin_res {
            msg.push_str(&format!("; stdin: {err}"));
        }
        if let Some(note) = stderr_drain_note {
            msg.push_str(&format!("; {note}"));
        }
        return Err(WorkspaceError::GitError(msg));
    }
    stdin_res.map_err(WorkspaceError::Io)
}

pub(crate) fn delete_git_snapshots_batch(
    primary_root: &Path,
    handles: &[SnapshotHandle],
) -> Result<(), WorkspaceError> {
    let mut seen = std::collections::BTreeSet::new();
    for handle in handles {
        if !handle.backend_is_git {
            return Err(WorkspaceError::GitError(
                "Snapshot handle does not belong to the git backend".to_string(),
            ));
        }
        if let Some(raw_ref) = handle.git_ref.as_deref().filter(|s| !s.is_empty()) {
            seen.insert(validate_snapshot_ref(raw_ref)?);
        }
    }
    if seen.is_empty() {
        return Ok(());
    }
    let actual_primary = resolve_primary_repo_root(primary_root).ok_or_else(|| {
        WorkspaceError::GitError(format!("Not a git repository: {}", primary_root.display()))
    })?;
    let mut payload = Vec::with_capacity(seen.iter().map(|r| r.len() + 9).sum());
    for git_ref in seen {
        payload.extend_from_slice(b"delete ");
        payload.extend_from_slice(git_ref.as_bytes());
        payload.extend_from_slice(b"\0\0");
    }
    run_git_update_ref_stdin(&actual_primary, payload)
}

pub(crate) fn delete_git_snapshot(
    primary_root: &Path,
    handle: &SnapshotHandle,
) -> Result<(), WorkspaceError> {
    if !handle.backend_is_git {
        return Err(WorkspaceError::GitError(
            "Snapshot handle does not belong to the git backend".to_string(),
        ));
    }
    let actual_primary = resolve_primary_repo_root(primary_root).ok_or_else(|| {
        WorkspaceError::GitError(format!("Not a git repository: {}", primary_root.display()))
    })?;
    let Some(raw_ref) = handle.git_ref.as_deref().filter(|s| !s.is_empty()) else {
        return Ok(());
    };
    let git_ref = validate_snapshot_ref(raw_ref)?;

    let show_out = run_git_capture(
        &actual_primary,
        &[
            OsStr::new("show-ref"),
            OsStr::new("--verify"),
            OsStr::new("--quiet"),
            OsStr::new("--"),
            OsStr::new(git_ref),
        ],
        &[],
        true,
    )?;
    match show_out.status.code() {
        Some(0) => {
            let del_out = run_git_capture(
                &actual_primary,
                &[
                    OsStr::new("update-ref"),
                    OsStr::new("-d"),
                    OsStr::new("--"),
                    OsStr::new(git_ref),
                ],
                &[],
                false,
            )?;
            if !del_out.status.success() {
                return Err(WorkspaceError::GitError(git_stderr_or_status(
                    &del_out,
                    "git update-ref -d",
                )));
            }
            Ok(())
        }
        Some(1) => Ok(()),
        _ => Err(WorkspaceError::GitError(git_stderr_or_status(
            &show_out,
            "git show-ref --verify",
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;
    use tempfile::TempDir;

    fn init_repo(dir: &Path) {
        fs::create_dir_all(dir).expect("mkdir repo");
        for args in [
            &["init"][..],
            &["config", "user.name", "Test"][..],
            &["config", "user.email", "test@example.com"][..],
        ] {
            let status = Command::new("git")
                .args(args)
                .current_dir(dir)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_SYSTEM", "/dev/null")
                .status()
                .expect("git");
            assert!(status.success(), "git {args:?} failed");
        }
        fs::write(dir.join("README.md"), "hello\n").expect("write");
        for args in [&["add", "."][..], &["commit", "-m", "init"][..]] {
            let status = Command::new("git")
                .args(args)
                .current_dir(dir)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_SYSTEM", "/dev/null")
                .status()
                .expect("git");
            assert!(status.success(), "git {args:?} failed");
        }
    }

    fn ref_exists(repo: &Path, git_ref: &str) -> bool {
        run_git_capture(
            repo,
            &[
                OsStr::new("show-ref"),
                OsStr::new("--verify"),
                OsStr::new("--quiet"),
                OsStr::new(git_ref),
            ],
            &[],
            true,
        )
        .expect("show-ref")
        .status
        .success()
    }

    #[test]
    fn delete_git_snapshots_batch_deletes_multiple_refs_in_one_batch() {
        let temp = TempDir::new().expect("tempdir");
        let repo = temp.path().join("repo");
        init_repo(&repo);

        let s1 = capture_git_snapshot(&repo, "snap-batch-1").expect("s1");
        let s2 = capture_git_snapshot(&repo, "snap-batch-2").expect("s2");
        let keep = capture_git_snapshot(&repo, "snap-batch-keep").expect("keep");

        let r1 = s1.handle.git_ref.clone().expect("r1");
        let r2 = s2.handle.git_ref.clone().expect("r2");
        let rk = keep.handle.git_ref.clone().expect("rk");
        assert!(ref_exists(&repo, &r1));
        assert!(ref_exists(&repo, &r2));
        assert!(ref_exists(&repo, &rk));

        let missing = SnapshotHandle {
            snapshot_id: "missing".to_string(),
            backend_is_git: true,
            git_ref: Some("refs/grein/snapshots/does-not-exist".to_string()),
            commit_oid: None,
            tree_oid: None,
            shadow_path: None,
        };
        delete_git_snapshots_batch(&repo, &[s1.handle.clone(), s1.handle, s2.handle, missing])
            .expect("batch delete with duplicate and missing refs");

        assert!(!ref_exists(&repo, &r1));
        assert!(!ref_exists(&repo, &r2));
        assert!(ref_exists(&repo, &rk));

        delete_git_snapshots_batch(&repo, &[]).expect("empty batch");

        let bad_ref = SnapshotHandle {
            snapshot_id: "bad".to_string(),
            backend_is_git: true,
            git_ref: Some("refs/heads/main".to_string()),
            commit_oid: None,
            tree_oid: None,
            shadow_path: None,
        };
        assert!(delete_git_snapshots_batch(&repo, &[bad_ref, keep.handle.clone()]).is_err());
        assert!(ref_exists(&repo, &rk), "rejected batch must not delete valid refs");

        let shadow_handle = SnapshotHandle {
            snapshot_id: "shadow".to_string(),
            backend_is_git: false,
            git_ref: None,
            commit_oid: None,
            tree_oid: None,
            shadow_path: None,
        };
        assert!(delete_git_snapshots_batch(&repo, &[shadow_handle]).is_err());
    }

    #[test]
    fn validate_snapshot_ref_enforces_snapshot_id_rules() {
        assert!(validate_snapshot_ref("refs/grein/snapshots/snap_1-ok").is_ok());
        let too_long = format!("refs/grein/snapshots/{}", "a".repeat(129));
        for bad in [
            "refs/heads/main",
            "refs/grein/snapshots/",
            "refs/grein/snapshots/-bad",
            "refs/grein/snapshots/a/b",
            "refs/grein/snapshots/a.b",
            "refs/grein/snapshots/a..b",
            "refs/grein/snapshots/a b",
            too_long.as_str(),
        ] {
            assert!(
                validate_snapshot_ref(bad).is_err(),
                "expected validate_snapshot_ref rejection for {bad:?}"
            );
        }
    }
}
