use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::allocator::{validate_thread_id, WorkspaceError};
use crate::git::run_git_readonly;
use crate::git_status::inspect_git_status;
use crate::port::{
    AllocatedWorktree, ApplyOutcome, ApplyPreflightReport, ApplyPreflightStatus, WorktreeDeltaStats,
};
use crate::process_runner::{self, ProcessError, ProcessOutput, ProcessRunOptions};
use crate::worktrees::{resolve_head_commit, resolve_primary_repo_root};

pub(crate) fn git_stderr_or_status(output: &ProcessOutput, label: &str) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    if stderr.is_empty() {
        format!("{label} failed with status {}", output.status)
    } else {
        stderr
    }
}

pub(crate) fn run_git_capture(
    dir: &Path,
    args: &[&OsStr],
    extra_env: &[(&str, &OsStr)],
    optional_locks: bool,
) -> Result<ProcessOutput, WorkspaceError> {
    if !dir.is_dir() {
        return Err(WorkspaceError::GitError(format!(
            "Not a directory: {}",
            dir.display()
        )));
    }
    let mut cmd = Command::new("git");
    cmd.arg("-C")
        .arg(dir)
        .args(args)
        .env("LC_ALL", "C")
        .env("GIT_TERMINAL_PROMPT", "0");
    process_runner::scrub_git_env(&mut cmd);
    if optional_locks {
        cmd.env("GIT_OPTIONAL_LOCKS", "0");
    }
    for (key, value) in extra_env {
        cmd.env(key, value);
    }
    let options = ProcessRunOptions {
        timeout: Some(std::time::Duration::from_secs(30)),
        isolate_process_group: true,
        ..ProcessRunOptions::default()
    };
    process_runner::run_command(cmd, &options).map_err(|err| match err {
        ProcessError::Spawn(io_err)
        | ProcessError::Wait(io_err)
        | ProcessError::PipeRead(io_err) => WorkspaceError::Io(io_err),
        ProcessError::Timeout(limit) => WorkspaceError::GitError(format!(
            "git command timed out after {}ms",
            limit.as_millis()
        )),
    })
}

pub(crate) fn validate_git_ref(git_ref: &str) -> Result<&str, WorkspaceError> {
    let trimmed = git_ref.trim();
    if trimmed.is_empty()
        || trimmed != git_ref
        || trimmed.starts_with('-')
        || trimmed.contains(['\0', '\n', '\r'])
        || trimmed.chars().any(char::is_whitespace)
    {
        return Err(WorkspaceError::GitError(format!(
            "Invalid git ref: {git_ref:?}"
        )));
    }
    Ok(trimmed)
}

fn validate_branch_name(repo_root: &Path, branch_name: &str) -> Result<(), WorkspaceError> {
    let trimmed = branch_name.trim();
    if trimmed.is_empty()
        || trimmed != branch_name
        || trimmed.starts_with('-')
        || trimmed.contains(['\0', '\n', '\r'])
        || trimmed.chars().any(char::is_whitespace)
    {
        return Err(WorkspaceError::GitError(format!(
            "Invalid branch name: {branch_name:?}"
        )));
    }
    let out = run_git_capture(
        repo_root,
        &[
            OsStr::new("check-ref-format"),
            OsStr::new("--branch"),
            OsStr::new(trimmed),
        ],
        &[],
        true,
    )?;
    if !out.status.success() {
        return Err(WorkspaceError::GitError(git_stderr_or_status(
            &out,
            "git check-ref-format",
        )));
    }
    Ok(())
}

pub(crate) fn resolve_git_ref_oid(
    repo_dir: &Path,
    git_ref: &str,
) -> Result<String, WorkspaceError> {
    let valid_ref = validate_git_ref(git_ref)?;
    let out = run_git_capture(
        repo_dir,
        &[
            OsStr::new("rev-parse"),
            OsStr::new("--verify"),
            OsStr::new(valid_ref),
        ],
        &[],
        true,
    )?;
    if !out.status.success() {
        return Err(WorkspaceError::GitError(git_stderr_or_status(
            &out,
            "git rev-parse",
        )));
    }
    let oid = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if oid.is_empty() {
        return Err(WorkspaceError::GitError(format!(
            "Empty object id for ref {valid_ref}"
        )));
    }
    Ok(oid)
}

/// Captures the full working-tree snapshot (committed + staged + unstaged + untracked)
/// as a git tree OID without mutating `worktree_dir`'s real git index.
pub(crate) fn capture_worktree_tree(worktree_dir: &Path) -> Result<String, WorkspaceError> {
    let tmp_dir = tempfile::tempdir()?;
    let tmp_index = tmp_dir.path().join("index");

    if let Some(raw_index_path) =
        run_git_readonly(worktree_dir, &["rev-parse", "--git-path", "index"])
    {
        let trimmed = raw_index_path.trim();
        if !trimmed.is_empty() {
            let p = PathBuf::from(trimmed);
            let real_index = if p.is_absolute() {
                p
            } else {
                worktree_dir.join(p)
            };
            if let Ok(meta) = fs::metadata(&real_index) {
                if meta.is_file() && meta.len() > 0 {
                    let real_mtime = meta.modified().ok();
                    if let Some(mtime) = real_mtime {
                        if fs::copy(&real_index, &tmp_index).is_ok() {
                            if fs::OpenOptions::new()
                                .write(true)
                                .open(&tmp_index)
                                .and_then(|f| f.set_modified(mtime))
                                .is_err()
                            {
                                let _ = fs::remove_file(&tmp_index);
                            }
                        } else {
                            let _ = fs::remove_file(&tmp_index);
                        }
                    } else {
                        let _ = fs::remove_file(&tmp_index);
                    }
                }
            }
        }
    }

    let index_env = [("GIT_INDEX_FILE", tmp_index.as_os_str())];
    let add_out = run_git_capture(
        worktree_dir,
        &[OsStr::new("add"), OsStr::new("-A")],
        &index_env,
        false,
    )?;
    if !add_out.status.success() {
        return Err(WorkspaceError::GitError(git_stderr_or_status(
            &add_out,
            "git add -A",
        )));
    }

    if !tmp_index.exists() {
        let empty_out = run_git_capture(
            worktree_dir,
            &[OsStr::new("read-tree"), OsStr::new("--empty")],
            &index_env,
            false,
        )?;
        if !empty_out.status.success() {
            return Err(WorkspaceError::GitError(git_stderr_or_status(
                &empty_out,
                "git read-tree --empty",
            )));
        }
    }

    let write_out = run_git_capture(worktree_dir, &[OsStr::new("write-tree")], &index_env, false)?;
    if !write_out.status.success() {
        return Err(WorkspaceError::GitError(git_stderr_or_status(
            &write_out,
            "git write-tree",
        )));
    }
    let tree_oid = String::from_utf8_lossy(&write_out.stdout)
        .trim()
        .to_string();
    if tree_oid.is_empty() {
        return Err(WorkspaceError::GitError(
            "git write-tree returned an empty tree id".to_string(),
        ));
    }
    Ok(tree_oid)
}

pub(crate) fn parse_numstat_with_files(stdout: &str) -> (usize, usize, usize) {
    let mut files_changed = 0usize;
    let mut insertions = 0usize;
    let mut deletions = 0usize;
    for line in stdout.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let mut parts = line.split('\t');
        let Some(add_col) = parts.next() else {
            continue;
        };
        let Some(del_col) = parts.next() else {
            continue;
        };
        if parts.next().is_none() {
            continue;
        }
        files_changed = files_changed.saturating_add(1);
        if let Ok(add) = add_col.trim().parse::<usize>() {
            insertions = insertions.saturating_add(add);
        }
        if let Ok(del) = del_col.trim().parse::<usize>() {
            deletions = deletions.saturating_add(del);
        }
    }
    (files_changed, insertions, deletions)
}

fn parse_merge_tree_conflicts(stdout: &str) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut lines = stdout.lines();
    let _tree_oid = lines.next();
    let mut in_messages = false;
    for line in lines {
        if !in_messages {
            if line.is_empty() {
                in_messages = true;
                continue;
            }
            if let Some((_, path)) = line.split_once('\t') {
                let trimmed = path.trim();
                if !trimmed.is_empty() {
                    seen.insert(trimmed.to_string());
                }
            }
        } else if let Some(rest) = line.strip_prefix("CONFLICT (") {
            if let Some((_, path)) = rest.split_once("Merge conflict in ") {
                let trimmed = path.trim();
                if !trimmed.is_empty() {
                    seen.insert(trimmed.to_string());
                }
            }
        }
    }
    if seen.is_empty() {
        seen.insert("merge conflict".to_string());
    }
    seen.into_iter().collect()
}

fn parse_apply_check_conflicts(stderr: &str) -> Vec<String> {
    let mut seen = BTreeSet::new();
    for line in stderr.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("error: patch failed: ") {
            if let Some((path, _)) = rest.rsplit_once(':') {
                let path = path.trim();
                if !path.is_empty() {
                    seen.insert(path.to_string());
                }
            }
        } else if let Some(rest) = trimmed.strip_prefix("error: ") {
            for suffix in [
                ": patch does not apply",
                ": already exists in working directory",
                ": does not exist in index",
                ": does not match index",
            ] {
                if let Some(path) = rest.strip_suffix(suffix) {
                    let path = path.trim();
                    if !path.is_empty() {
                        seen.insert(path.to_string());
                    }
                    break;
                }
            }
        }
    }
    if seen.is_empty() {
        let summary = stderr.trim();
        if !summary.is_empty() {
            seen.insert(summary.to_string());
        } else {
            seen.insert("patch does not apply cleanly".to_string());
        }
    }
    seen.into_iter().collect()
}

pub(crate) fn diff_tree_binary(
    repo_dir: &Path,
    base_ref: &str,
    racer_tree: &str,
) -> Result<Vec<u8>, WorkspaceError> {
    let out = run_git_capture(
        repo_dir,
        &[
            OsStr::new("-c"),
            OsStr::new("diff.noprefix=false"),
            OsStr::new("-c"),
            OsStr::new("diff.mnemonicPrefix=false"),
            OsStr::new("diff"),
            OsStr::new("--no-ext-diff"),
            OsStr::new("--no-textconv"),
            OsStr::new("--no-color"),
            OsStr::new("--binary"),
            OsStr::new(base_ref),
            OsStr::new(racer_tree),
            OsStr::new("--"),
        ],
        &[],
        true,
    )?;
    if !out.status.success() {
        return Err(WorkspaceError::GitError(git_stderr_or_status(
            &out,
            "git diff --binary",
        )));
    }
    if out.stdout_truncated {
        return Err(WorkspaceError::GitError(
            "git diff --binary output truncated".to_string(),
        ));
    }
    Ok(out.stdout)
}

pub(crate) fn count_diff_files_between(
    repo_dir: &Path,
    base_ref: &str,
    racer_tree: &str,
) -> Result<usize, WorkspaceError> {
    let out = run_git_capture(
        repo_dir,
        &[
            OsStr::new("-c"),
            OsStr::new("core.quotePath=false"),
            OsStr::new("diff"),
            OsStr::new("--numstat"),
            OsStr::new(base_ref),
            OsStr::new(racer_tree),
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
    let (files_changed, _, _) = parse_numstat_with_files(&stdout);
    Ok(files_changed)
}

fn preview_via_apply_check(
    target_dir: &Path,
    racer_dir: &Path,
    base_ref: &str,
    racer_tree: &str,
) -> Result<ApplyPreflightStatus, WorkspaceError> {
    let patch_bytes = diff_tree_binary(racer_dir, base_ref, racer_tree)?;
    if patch_bytes.iter().all(|b| b.is_ascii_whitespace()) {
        return Ok(ApplyPreflightStatus::Clean);
    }
    let tmp_dir = tempfile::tempdir()?;
    let patch_path = tmp_dir.path().join("diff.patch");
    fs::write(&patch_path, &patch_bytes)?;
    let check_out = run_git_capture(
        target_dir,
        &[
            OsStr::new("-c"),
            OsStr::new("core.quotePath=false"),
            OsStr::new("apply"),
            OsStr::new("--check"),
            OsStr::new("--3way"),
            OsStr::new("--"),
            patch_path.as_os_str(),
        ],
        &[],
        true,
    )?;
    if check_out.status.success() {
        Ok(ApplyPreflightStatus::Clean)
    } else {
        let stderr = String::from_utf8_lossy(&check_out.stderr);
        Ok(ApplyPreflightStatus::Conflicts(
            parse_apply_check_conflicts(&stderr),
        ))
    }
}

pub(crate) fn create_worktree_at_ref(
    worktrees_base_dir: &Path,
    primary_hint: &Path,
    slug: &str,
    branch_name: &str,
    base_ref: Option<&str>,
) -> Result<AllocatedWorktree, WorkspaceError> {
    let slug = validate_thread_id(slug)?;
    let actual_primary = resolve_primary_repo_root(primary_hint).ok_or_else(|| {
        WorkspaceError::GitError(format!("Not a git repository: {}", primary_hint.display()))
    })?;
    validate_branch_name(&actual_primary, branch_name)?;

    let start_point = match base_ref {
        Some(raw_ref) => resolve_git_ref_oid(&actual_primary, raw_ref)?,
        None => resolve_head_commit(primary_hint).ok_or_else(|| {
            WorkspaceError::GitError(format!(
                "Repository {} has no HEAD commit and no base_ref was provided",
                primary_hint.display()
            ))
        })?,
    };

    let validated_base =
        grein_core::paths::validate_worktree_root_for_repo(worktrees_base_dir, &actual_primary)
            .map_err(|err| {
                WorkspaceError::GitError(format!(
                    "invalid worktree root '{}': {err}",
                    worktrees_base_dir.display()
                ))
            })?;
    let repo_worktrees_dir =
        grein_core::paths::worktrees_dir_for_repo_with_base(&validated_base, &actual_primary);
    fs::create_dir_all(&repo_worktrees_dir)?;
    let canon_wt_dir = fs::canonicalize(&repo_worktrees_dir)?;
    let dest_dir = canon_wt_dir.join(slug);
    if dest_dir.parent() != Some(canon_wt_dir.as_path()) {
        return Err(WorkspaceError::InvalidPath);
    }
    if fs::symlink_metadata(&dest_dir).is_ok() {
        return Err(WorkspaceError::GitError(format!(
            "Worktree directory already exists: {}",
            dest_dir.display()
        )));
    }

    let ref_name = format!("refs/heads/{branch_name}");
    if run_git_readonly(
        &actual_primary,
        &["show-ref", "--verify", "--quiet", &ref_name],
    )
    .is_some()
    {
        return Err(WorkspaceError::GitError(format!(
            "Branch already exists: {branch_name}"
        )));
    }

    let add_out = run_git_capture(
        &actual_primary,
        &[
            OsStr::new("worktree"),
            OsStr::new("add"),
            OsStr::new("-b"),
            OsStr::new(branch_name),
            OsStr::new("--"),
            dest_dir.as_os_str(),
            OsStr::new(&start_point),
        ],
        &[],
        false,
    )?;
    if !add_out.status.success() {
        return Err(WorkspaceError::GitError(git_stderr_or_status(
            &add_out,
            "git worktree add",
        )));
    }

    let final_path = fs::canonicalize(&dest_dir).unwrap_or(dest_dir);
    Ok(AllocatedWorktree {
        primary_root: actual_primary,
        path: final_path,
        branch: Some(branch_name.to_string()),
        base_ref: Some(start_point),
    })
}

pub(crate) fn compute_delta_from_base(
    worktree_dir: &Path,
    base_ref: Option<&str>,
) -> Result<WorktreeDeltaStats, WorkspaceError> {
    if !worktree_dir.is_dir() {
        return Err(WorkspaceError::GitError(format!(
            "Worktree directory not found: {}",
            worktree_dir.display()
        )));
    }

    let fallback_from_status = || -> Result<WorktreeDeltaStats, WorkspaceError> {
        let status = inspect_git_status(worktree_dir).ok_or_else(|| {
            WorkspaceError::GitError(format!("Not a git worktree: {}", worktree_dir.display()))
        })?;
        Ok(WorktreeDeltaStats {
            files_changed: status.dirty_count,
            insertions: status.added_lines,
            deletions: status.deleted_lines,
            dirty: status.dirty_count > 0,
        })
    };

    let Some(raw_base) = base_ref else {
        return fallback_from_status();
    };
    let valid_base = validate_git_ref(raw_base)?;
    if valid_base == "HEAD" && resolve_head_commit(worktree_dir).is_none() {
        return fallback_from_status();
    }
    let resolved_base = resolve_git_ref_oid(worktree_dir, valid_base)?;

    let racer_tree = capture_worktree_tree(worktree_dir)?;
    let numstat_out = run_git_capture(
        worktree_dir,
        &[
            OsStr::new("-c"),
            OsStr::new("core.quotePath=false"),
            OsStr::new("diff"),
            OsStr::new("--numstat"),
            OsStr::new(&resolved_base),
            OsStr::new(&racer_tree),
            OsStr::new("--"),
        ],
        &[],
        true,
    )?;
    if !numstat_out.status.success() {
        return Err(WorkspaceError::GitError(git_stderr_or_status(
            &numstat_out,
            "git diff --numstat",
        )));
    }
    if numstat_out.stdout_truncated {
        return Err(WorkspaceError::GitError(
            "git diff --numstat output truncated".to_string(),
        ));
    }

    let stdout = String::from_utf8_lossy(&numstat_out.stdout);
    let (files_changed, insertions, deletions) = parse_numstat_with_files(&stdout);
    let dirty = run_git_readonly(worktree_dir, &["status", "--porcelain=v1"])
        .is_some_and(|out| !out.trim().is_empty());

    Ok(WorktreeDeltaStats {
        files_changed,
        insertions,
        deletions,
        dirty,
    })
}

pub(crate) fn preview_apply_3way(
    target_dir: &Path,
    base_ref: Option<&str>,
    racer_dir: &Path,
) -> Result<ApplyPreflightReport, WorkspaceError> {
    if !target_dir.is_dir() {
        return Err(WorkspaceError::GitError(format!(
            "Target directory not found: {}",
            target_dir.display()
        )));
    }
    if !racer_dir.is_dir() {
        return Err(WorkspaceError::GitError(format!(
            "Racer directory not found: {}",
            racer_dir.display()
        )));
    }

    let status = inspect_git_status(target_dir).ok_or_else(|| {
        WorkspaceError::GitError(format!("Not a git repository: {}", target_dir.display()))
    })?;
    let target_head = resolve_head_commit(target_dir);
    let resolved_base = match base_ref {
        Some(raw) => Some(resolve_git_ref_oid(target_dir, raw)?),
        None => target_head.clone(),
    };
    let target_head_moved = match (&resolved_base, &target_head) {
        (Some(base), Some(head)) => base != head,
        _ => false,
    };

    if status.dirty_count > 0 {
        return Ok(ApplyPreflightReport {
            status: ApplyPreflightStatus::DirtyTarget {
                dirty_files: status.dirty_count,
            },
            target_head_moved,
        });
    }

    let Some(base_oid) = resolved_base else {
        return Ok(ApplyPreflightReport {
            status: ApplyPreflightStatus::Unsupported(
                "Target repository has no commits (unborn HEAD)".to_string(),
            ),
            target_head_moved,
        });
    };

    let racer_tree = capture_worktree_tree(racer_dir)?;
    let quiet_out = run_git_capture(
        racer_dir,
        &[
            OsStr::new("diff"),
            OsStr::new("--quiet"),
            OsStr::new(&base_oid),
            OsStr::new(&racer_tree),
            OsStr::new("--"),
        ],
        &[],
        true,
    )?;
    if quiet_out.status.success() {
        return Ok(ApplyPreflightReport {
            status: ApplyPreflightStatus::Clean,
            target_head_moved,
        });
    }

    if target_head.is_none() {
        let fallback_status =
            preview_via_apply_check(target_dir, racer_dir, &base_oid, &racer_tree)?;
        return Ok(ApplyPreflightReport {
            status: fallback_status,
            target_head_moved,
        });
    }

    let merge_base_arg = format!("--merge-base={base_oid}");
    let merge_out = run_git_capture(
        target_dir,
        &[
            OsStr::new("-c"),
            OsStr::new("core.quotePath=false"),
            OsStr::new("merge-tree"),
            OsStr::new("--write-tree"),
            OsStr::new(&merge_base_arg),
            OsStr::new("HEAD"),
            OsStr::new(&racer_tree),
        ],
        &[],
        true,
    )?;

    let preflight_status = match merge_out.status.code() {
        Some(0) => ApplyPreflightStatus::Clean,
        Some(1) => {
            let stdout = String::from_utf8_lossy(&merge_out.stdout);
            ApplyPreflightStatus::Conflicts(parse_merge_tree_conflicts(&stdout))
        }
        Some(129) => preview_via_apply_check(target_dir, racer_dir, &base_oid, &racer_tree)?,
        _ => {
            let stderr_lower = String::from_utf8_lossy(&merge_out.stderr).to_ascii_lowercase();
            if stderr_lower.contains("unknown option")
                || stderr_lower.contains("usage: git merge-tree")
            {
                preview_via_apply_check(target_dir, racer_dir, &base_oid, &racer_tree)?
            } else {
                return Err(WorkspaceError::GitError(git_stderr_or_status(
                    &merge_out,
                    "git merge-tree",
                )));
            }
        }
    };

    Ok(ApplyPreflightReport {
        status: preflight_status,
        target_head_moved,
    })
}

pub(crate) fn apply_winner_3way(
    target_dir: &Path,
    base_ref: Option<&str>,
    racer_dir: &Path,
    allow_dirty_target: bool,
) -> Result<ApplyOutcome, WorkspaceError> {
    if !target_dir.is_dir() {
        return Err(WorkspaceError::GitError(format!(
            "Target directory not found: {}",
            target_dir.display()
        )));
    }
    if !racer_dir.is_dir() {
        return Err(WorkspaceError::GitError(format!(
            "Racer directory not found: {}",
            racer_dir.display()
        )));
    }

    let status = inspect_git_status(target_dir).ok_or_else(|| {
        WorkspaceError::GitError(format!("Not a git repository: {}", target_dir.display()))
    })?;
    if !allow_dirty_target && status.dirty_count > 0 {
        return Err(WorkspaceError::GitError(format!(
            "Target workspace {} has {} uncommitted change(s); refusing to apply onto dirty target",
            target_dir.display(),
            status.dirty_count
        )));
    }

    let racer_tree = capture_worktree_tree(racer_dir)?;
    let base_oid = match base_ref {
        Some(raw) => resolve_git_ref_oid(target_dir, raw)?,
        None => {
            if let Some(head) =
                resolve_head_commit(target_dir).or_else(|| resolve_head_commit(racer_dir))
            {
                head
            } else {
                let empty_out = run_git_capture(
                    racer_dir,
                    &[
                        OsStr::new("hash-object"),
                        OsStr::new("-t"),
                        OsStr::new("tree"),
                        OsStr::new("/dev/null"),
                    ],
                    &[],
                    true,
                )?;
                if !empty_out.status.success() {
                    return Err(WorkspaceError::GitError(git_stderr_or_status(
                        &empty_out,
                        "git hash-object",
                    )));
                }
                String::from_utf8_lossy(&empty_out.stdout)
                    .trim()
                    .to_string()
            }
        }
    };

    let patch_bytes = diff_tree_binary(racer_dir, &base_oid, &racer_tree)?;
    if patch_bytes.iter().all(|b| b.is_ascii_whitespace()) {
        return Ok(ApplyOutcome {
            applied: true,
            files_changed: 0,
            conflicting_files: Vec::new(),
            summary: "No file changes to apply".to_string(),
        });
    }

    let files_changed = count_diff_files_between(racer_dir, &base_oid, &racer_tree)?;
    let tmp_dir = tempfile::tempdir()?;
    let patch_path = tmp_dir.path().join("diff.patch");
    fs::write(&patch_path, &patch_bytes)?;

    let apply_out = run_git_capture(
        target_dir,
        &[
            OsStr::new("apply"),
            OsStr::new("--3way"),
            OsStr::new("--"),
            patch_path.as_os_str(),
        ],
        &[],
        false,
    )?;

    let unmerged_out = run_git_capture(
        target_dir,
        &[
            OsStr::new("-c"),
            OsStr::new("core.quotePath=false"),
            OsStr::new("diff"),
            OsStr::new("--name-only"),
            OsStr::new("--diff-filter=U"),
            OsStr::new("--"),
        ],
        &[],
        true,
    )?;
    if unmerged_out.stdout_truncated {
        return Err(WorkspaceError::GitError(
            "git diff --name-only --diff-filter=U output truncated".to_string(),
        ));
    }
    let conflicting_files: Vec<String> = if unmerged_out.status.success() {
        String::from_utf8_lossy(&unmerged_out.stdout)
            .lines()
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty())
            .collect()
    } else {
        Vec::new()
    };

    if apply_out.status.success() && conflicting_files.is_empty() {
        return Ok(ApplyOutcome {
            applied: true,
            files_changed,
            conflicting_files,
            summary: format!("Applied {files_changed} file(s) cleanly"),
        });
    }

    if !conflicting_files.is_empty() {
        let joined = conflicting_files.join(", ");
        return Ok(ApplyOutcome {
            applied: true,
            files_changed,
            conflicting_files,
            summary: format!(
                "Applied {files_changed} file(s) with conflicts; resolve conflict markers in: {joined}"
            ),
        });
    }

    Err(WorkspaceError::GitError(git_stderr_or_status(
        &apply_out,
        "git apply --3way",
    )))
}

#[cfg(test)]
#[path = "patch_apply_tests.rs"]
mod patch_apply_tests;
