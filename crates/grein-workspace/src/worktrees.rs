use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::allocator::WorkspaceError;
use crate::git::run_git_readonly;
use crate::git_status::inspect_git_status;
use crate::process_runner::{self, ProcessError, ProcessOutput, ProcessRunOptions};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredWorktree {
    pub repo_root: PathBuf,
    pub repo_name: String,
    pub path: PathBuf,
    pub branch: Option<String>,
    pub head_short: Option<String>,
    pub is_primary: bool,
    pub is_detached: bool,
    pub is_grein_managed: bool,
    pub dirty_count: usize,
    pub added_lines: usize,
    pub deleted_lines: usize,
}

#[derive(Default)]
struct RawWorktreeBlock {
    path: Option<PathBuf>,
    head: Option<String>,
    branch: Option<String>,
    is_detached: bool,
    is_bare: bool,
    is_prunable: bool,
}

pub fn resolve_primary_repo_root(path: &Path) -> Option<PathBuf> {
    let stdout = run_git_readonly(path, &["worktree", "list", "--porcelain"])?;
    let primary_dir = stdout
        .lines()
        .find_map(|line| line.strip_prefix("worktree "))
        .filter(|dir| !dir.is_empty())?;
    fs::canonicalize(Path::new(primary_dir)).ok()
}

pub fn resolve_worktree_toplevel(path: &Path) -> Option<PathBuf> {
    let stdout = run_git_readonly(path, &["rev-parse", "--show-toplevel"])?;
    let toplevel = stdout.trim_end_matches(['\r', '\n']);
    if toplevel.is_empty() {
        return None;
    }
    fs::canonicalize(Path::new(toplevel)).ok()
}

pub fn current_branch_name(path: &Path) -> Option<String> {
    let stdout = run_git_readonly(path, &["symbolic-ref", "--quiet", "--short", "HEAD"])?;
    let branch = stdout.trim();
    (!branch.is_empty()).then(|| branch.to_string())
}

pub fn resolve_head_commit(path: &Path) -> Option<String> {
    let stdout = run_git_readonly(path, &["rev-parse", "--verify", "HEAD"])?;
    let sha = stdout.trim();
    (!sha.is_empty()).then(|| sha.to_string())
}

pub fn sanitize_worktree_dir_slug(branch: &str) -> String {
    let mapped: String = branch
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-' {
                c
            } else {
                '-'
            }
        })
        .collect();

    let mut no_dotdot = String::with_capacity(mapped.len());
    let mut chars = mapped.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '.' && chars.peek() == Some(&'.') {
            while chars.peek() == Some(&'.') {
                chars.next();
            }
            no_dotdot.push('-');
        } else {
            no_dotdot.push(c);
        }
    }

    let mut collapsed = String::with_capacity(no_dotdot.len());
    let mut prev_dash = false;
    for c in no_dotdot.chars() {
        if c == '-' {
            if !prev_dash {
                collapsed.push('-');
                prev_dash = true;
            }
        } else {
            collapsed.push(c);
            prev_dash = false;
        }
    }

    let trimmed = collapsed.trim_matches(['.', '-']);
    if trimmed.is_empty() {
        "worktree".to_string()
    } else {
        trimmed.to_string()
    }
}

fn grein_managed_dirs_for_repo(repo_root: &Path, configured_dirs: &[PathBuf]) -> Vec<PathBuf> {
    if !configured_dirs.is_empty() {
        let mut dirs = Vec::with_capacity(configured_dirs.len());
        for raw in configured_dirs {
            let canon = fs::canonicalize(raw).unwrap_or_else(|_| raw.clone());
            if !dirs.contains(&canon) {
                dirs.push(canon);
            }
        }
        return dirs;
    }

    let active = grein_core::paths::worktrees_dir_for_repo(repo_root);
    let mut dirs = vec![fs::canonicalize(&active).unwrap_or(active)];
    let legacy_default = grein_core::paths::worktrees_dir_for_repo_with_base(
        &grein_core::paths::default_worktrees_base_dir(),
        repo_root,
    );
    let legacy_canon = fs::canonicalize(&legacy_default).unwrap_or(legacy_default);
    if !dirs.contains(&legacy_canon) {
        dirs.push(legacy_canon);
    }
    dirs
}

fn is_under_any_managed_dir(canonical_path: &Path, managed_dirs: &[PathBuf]) -> bool {
    managed_dirs
        .iter()
        .any(|dir| canonical_path != dir && canonical_path.starts_with(dir))
}

pub fn list_repo_worktrees(repo_hint: &Path) -> Vec<DiscoveredWorktree> {
    list_repo_worktrees_with_base(repo_hint, None)
}

pub fn list_repo_worktrees_with_base(
    repo_hint: &Path,
    worktrees_dir_override: Option<&Path>,
) -> Vec<DiscoveredWorktree> {
    let overrides: Vec<PathBuf> = worktrees_dir_override
        .map(|p| vec![p.to_path_buf()])
        .unwrap_or_default();
    list_repo_worktrees_with_bases(repo_hint, &overrides)
}

pub(crate) fn list_repo_worktrees_with_bases(
    repo_hint: &Path,
    worktrees_dir_overrides: &[PathBuf],
) -> Vec<DiscoveredWorktree> {
    let Some(stdout) = run_git_readonly(repo_hint, &["worktree", "list", "--porcelain"]) else {
        return Vec::new();
    };

    let blocks = parse_porcelain_blocks(&stdout);
    let Some(primary_block_path) = blocks.first().and_then(|block| block.path.as_deref()) else {
        return Vec::new();
    };
    let Ok(repo_root) = fs::canonicalize(primary_block_path) else {
        return Vec::new();
    };
    let repo_name = path_basename(&repo_root);
    let managed_dirs = grein_managed_dirs_for_repo(&repo_root, worktrees_dir_overrides);

    let mut worktrees = Vec::with_capacity(blocks.len());
    for (idx, block) in blocks.into_iter().enumerate() {
        let Some(entry_path) = block.path else {
            continue;
        };
        if block.is_prunable || !entry_path.is_dir() {
            continue;
        }
        let Ok(canonical_path) = fs::canonicalize(&entry_path) else {
            continue;
        };

        let is_primary = idx == 0 || (!block.is_bare && canonical_path.join(".git").is_dir());
        let head_short = block
            .head
            .as_deref()
            .map(|h| h.chars().take(7).collect::<String>())
            .filter(|h| !h.is_empty());
        let branch = block.branch;
        let is_grein_managed =
            !is_primary && is_under_any_managed_dir(&canonical_path, &managed_dirs);
        let (dirty_count, added_lines, deleted_lines) = inspect_git_status(&entry_path)
            .map(|status| (status.dirty_count, status.added_lines, status.deleted_lines))
            .unwrap_or((0, 0, 0));

        worktrees.push(DiscoveredWorktree {
            repo_root: repo_root.clone(),
            repo_name: repo_name.clone(),
            path: canonical_path,
            branch,
            head_short,
            is_primary,
            is_detached: block.is_detached,
            is_grein_managed,
            dirty_count,
            added_lines,
            deleted_lines,
        });
    }

    worktrees
}

pub fn list_worktrees_across_paths(
    paths: &[PathBuf],
    preferred_repo_hint: Option<&Path>,
) -> Vec<DiscoveredWorktree> {
    list_worktrees_across_paths_with(paths, preferred_repo_hint, |_| None)
}

pub(crate) fn list_worktrees_across_paths_with(
    paths: &[PathBuf],
    preferred_repo_hint: Option<&Path>,
    resolve_worktrees_dir: impl Fn(&Path) -> Option<PathBuf>,
) -> Vec<DiscoveredWorktree> {
    list_worktrees_across_paths_with_bases(paths, preferred_repo_hint, |root| {
        resolve_worktrees_dir(root).into_iter().collect()
    })
}

pub(crate) fn list_worktrees_across_paths_with_bases(
    paths: &[PathBuf],
    preferred_repo_hint: Option<&Path>,
    resolve_worktrees_dirs: impl Fn(&Path) -> Vec<PathBuf>,
) -> Vec<DiscoveredWorktree> {
    let preferred_root = preferred_repo_hint.and_then(resolve_primary_repo_root);

    let mut seen_roots = HashSet::new();
    for path in paths
        .iter()
        .map(PathBuf::as_path)
        .chain(preferred_repo_hint)
    {
        if let Some(root) = resolve_primary_repo_root(path) {
            seen_roots.insert(root);
        }
    }

    let mut all_worktrees: Vec<DiscoveredWorktree> = seen_roots
        .into_iter()
        .flat_map(|root| {
            let override_dirs = resolve_worktrees_dirs(&root);
            list_repo_worktrees_with_bases(&root, &override_dirs)
        })
        .collect();

    all_worktrees.sort_by(|a, b| {
        worktree_sort_key(a, preferred_root.as_deref())
            .cmp(&worktree_sort_key(b, preferred_root.as_deref()))
    });

    all_worktrees
}

struct RemovalCandidate {
    path: PathBuf,
    branch: Option<String>,
    is_primary: bool,
    is_grein_managed: bool,
}

fn find_worktree_for_removal(
    primary_root: &Path,
    canonical_target: &Path,
    worktrees_dir_overrides: &[PathBuf],
) -> Option<RemovalCandidate> {
    let stdout = run_git_readonly(primary_root, &["worktree", "list", "--porcelain"])?;
    let blocks = parse_porcelain_blocks(&stdout);
    let primary_block_path = blocks.first().and_then(|block| block.path.as_deref())?;
    let repo_root = fs::canonicalize(primary_block_path).ok()?;
    let managed_dirs = grein_managed_dirs_for_repo(&repo_root, worktrees_dir_overrides);

    for (idx, block) in blocks.into_iter().enumerate() {
        let Some(entry_path) = block.path else {
            continue;
        };
        if block.is_prunable || !entry_path.is_dir() {
            continue;
        }
        let Ok(canonical_path) = fs::canonicalize(&entry_path) else {
            continue;
        };
        if canonical_path != canonical_target {
            continue;
        }
        let is_primary = idx == 0 || (!block.is_bare && canonical_path.join(".git").is_dir());
        let is_grein_managed =
            !is_primary && is_under_any_managed_dir(&canonical_path, &managed_dirs);
        return Some(RemovalCandidate {
            path: canonical_path,
            branch: block.branch,
            is_primary,
            is_grein_managed,
        });
    }
    None
}

pub fn remove_worktree(
    repo_root: &Path,
    target_path: &Path,
    force: bool,
    delete_branch: bool,
) -> Result<Option<String>, WorkspaceError> {
    remove_worktree_with_base(repo_root, target_path, force, delete_branch, None)
}

pub fn remove_worktree_with_base(
    repo_root: &Path,
    target_path: &Path,
    force: bool,
    delete_branch: bool,
    worktrees_dir_override: Option<&Path>,
) -> Result<Option<String>, WorkspaceError> {
    let overrides: Vec<PathBuf> = worktrees_dir_override
        .map(|p| vec![p.to_path_buf()])
        .unwrap_or_default();
    remove_worktree_with_bases(repo_root, target_path, force, delete_branch, &overrides)
}

pub(crate) fn remove_worktree_with_bases(
    repo_root: &Path,
    target_path: &Path,
    force: bool,
    delete_branch: bool,
    worktrees_dir_overrides: &[PathBuf],
) -> Result<Option<String>, WorkspaceError> {
    let primary_root = resolve_primary_repo_root(repo_root).ok_or_else(|| {
        WorkspaceError::GitError(format!("Not a git repository: {}", repo_root.display()))
    })?;

    let canonical_target = fs::canonicalize(target_path).map_err(|_| {
        WorkspaceError::GitError(format!(
            "Unknown or missing worktree path: {}",
            target_path.display()
        ))
    })?;

    let entry =
        find_worktree_for_removal(&primary_root, &canonical_target, worktrees_dir_overrides)
            .ok_or_else(|| {
                WorkspaceError::GitError(format!(
                    "Path is not a registered worktree of {}: {}",
                    primary_root.display(),
                    canonical_target.display()
                ))
            })?;

    if entry.is_primary {
        return Err(WorkspaceError::GitError(
            "Cannot remove the primary worktree".to_string(),
        ));
    }

    let mut remove_args = vec![OsStr::new("worktree"), OsStr::new("remove")];
    if force {
        remove_args.push(OsStr::new("--force"));
    }
    remove_args.push(OsStr::new("--"));
    remove_args.push(entry.path.as_os_str());
    run_git_mutating(&primary_root, &remove_args)?;

    if delete_branch && entry.is_grein_managed {
        if let Some(ref branch_name) = entry.branch {
            let delete_args = [
                OsStr::new("branch"),
                OsStr::new("-D"),
                OsStr::new("--"),
                OsStr::new(branch_name.as_str()),
            ];
            run_git_mutating(&primary_root, &delete_args)?;
            return Ok(Some(branch_name.clone()));
        }
    }

    Ok(None)
}

pub fn worktree_diff_preview(path: &Path, max_lines: usize) -> String {
    if !path.is_dir() {
        return "Worktree directory not found\n".to_string();
    }

    let Some(status_out) = run_git_readonly(path, &["status", "--short", "--branch"]) else {
        return "Not a git worktree\n".to_string();
    };
    let status_trimmed = status_out.trim_end_matches(['\r', '\n']);
    let has_status_entries = status_trimmed
        .lines()
        .any(|line| !line.starts_with("## ") && !line.trim().is_empty());

    let has_head = run_git_readonly(path, &["rev-parse", "--verify", "HEAD"]).is_some();
    let (stat_out, diff_out) = if has_head {
        (
            run_git_readonly(path, &["diff", "--stat", "HEAD"]).unwrap_or_default(),
            run_git_readonly(path, &["diff", "--no-color", "HEAD"]).unwrap_or_default(),
        )
    } else {
        (
            run_git_readonly(path, &["diff", "--cached", "--stat"]).unwrap_or_default(),
            run_git_readonly(path, &["diff", "--cached", "--no-color"]).unwrap_or_default(),
        )
    };
    let stat_trimmed = stat_out.trim_end_matches(['\r', '\n']);
    let diff_trimmed = diff_out.trim_end_matches(['\r', '\n']);

    let mut preview = String::new();
    if !status_trimmed.is_empty() {
        preview.push_str(status_trimmed);
        preview.push('\n');
    }

    if !has_status_entries && diff_trimmed.is_empty() {
        preview.push_str("\nClean working tree (no uncommitted changes)\n");
    } else {
        if !stat_trimmed.is_empty() {
            preview.push('\n');
            preview.push_str(stat_trimmed);
            preview.push('\n');
        }
        if !diff_trimmed.is_empty() {
            preview.push('\n');
            preview.push_str(diff_trimmed);
            preview.push('\n');
        }
    }

    truncate_diff_preview(preview, max_lines)
}

pub fn prune_worktrees(repo_hint: &Path) -> Result<String, WorkspaceError> {
    let primary_root = resolve_primary_repo_root(repo_hint).ok_or_else(|| {
        WorkspaceError::GitError(format!("Not a git repository: {}", repo_hint.display()))
    })?;

    let args = [
        OsStr::new("worktree"),
        OsStr::new("prune"),
        OsStr::new("--verbose"),
    ];
    let output = run_git_mutating_output(&primary_root, &args)?;

    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    let combined = match (stdout.is_empty(), stderr.is_empty()) {
        (true, true) => "Worktrees clean (nothing to prune)".to_string(),
        (false, true) => stdout,
        (true, false) => stderr,
        (false, false) => format!("{stdout}\n{stderr}"),
    };
    Ok(combined)
}

fn parse_porcelain_blocks(stdout: &str) -> Vec<RawWorktreeBlock> {
    let mut blocks = Vec::new();
    let mut current = RawWorktreeBlock::default();

    for line in stdout.lines() {
        if line.trim().is_empty() {
            if current.path.is_some() {
                blocks.push(std::mem::take(&mut current));
            }
            continue;
        }

        if let Some(dir) = line.strip_prefix("worktree ") {
            current.path = Some(PathBuf::from(dir));
        } else if let Some(head) = line.strip_prefix("HEAD ") {
            current.head = Some(head.trim().to_string());
        } else if let Some(branch_ref) = line.strip_prefix("branch ") {
            let trimmed = branch_ref.trim();
            let stripped = trimmed.strip_prefix("refs/heads/").unwrap_or(trimmed);
            current.branch = (!stripped.is_empty()).then(|| stripped.to_string());
        } else if line == "detached" {
            current.is_detached = true;
        } else if line == "bare" {
            current.is_bare = true;
        } else if line == "prunable" || line.starts_with("prunable ") {
            current.is_prunable = true;
        }
    }

    if current.path.is_some() {
        blocks.push(current);
    }

    blocks
}

pub(crate) fn worktree_sort_key<'a>(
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

pub(crate) fn truncate_diff_preview(preview: String, max_lines: usize) -> String {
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

pub(crate) fn path_basename(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

fn run_git_mutating(repo_root: &Path, args: &[&OsStr]) -> Result<(), WorkspaceError> {
    run_git_mutating_output(repo_root, args).map(|_| ())
}

fn run_git_mutating_output(
    repo_root: &Path,
    args: &[&OsStr],
) -> Result<ProcessOutput, WorkspaceError> {
    let mut cmd = Command::new("git");
    cmd.arg("-C")
        .arg(repo_root)
        .args(args)
        .env("LC_ALL", "C")
        .env("GIT_TERMINAL_PROMPT", "0");
    process_runner::scrub_git_env(&mut cmd);

    let options = ProcessRunOptions {
        timeout: Some(std::time::Duration::from_secs(30)),
        isolate_process_group: true,
        ..ProcessRunOptions::default()
    };
    let output = process_runner::run_command(cmd, &options).map_err(|err| match err {
        ProcessError::Spawn(io_err)
        | ProcessError::Wait(io_err)
        | ProcessError::PipeRead(io_err) => WorkspaceError::Io(io_err),
        other => WorkspaceError::GitError(other.to_string()),
    })?;

    if output.status.success() {
        return Ok(output);
    }

    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    let msg = if stderr.is_empty() {
        format!("git command failed with status {}", output.status)
    } else {
        stderr
    };
    Err(WorkspaceError::GitError(msg))
}
