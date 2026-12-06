use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::git::{run_git_readonly, run_git_readonly_with_timeout, GitError};

const GIT_NUMSTAT_TIMEOUT: Duration = Duration::from_millis(1500);

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RepoGitStatus {
    pub branch: Option<String>,
    pub dirty_count: usize,
    pub is_worktree: bool,
    #[serde(default)]
    pub added_lines: usize,
    #[serde(default)]
    pub deleted_lines: usize,
}

pub fn inspect_git_status(path: &Path) -> Option<RepoGitStatus> {
    if !path.is_dir() {
        return None;
    }

    let stdout = run_git_readonly(path, &["status", "--porcelain=v1", "-b"])?;
    let mut lines = stdout.lines().peekable();

    let branch = if lines.peek().is_some_and(|first| first.starts_with("## ")) {
        lines
            .next()
            .and_then(|header| parse_branch_header(path, header))
    } else {
        None
    };

    let dirty_count = lines.filter(|line| !line.trim().is_empty()).count();

    let toplevel = run_git_readonly(path, &["rev-parse", "--show-toplevel"])
        .map(|out| out.trim_end_matches(['\r', '\n']).to_string())
        .filter(|out| !out.is_empty())
        .map(PathBuf::from);
    let repo_root = toplevel.as_deref().unwrap_or(path);
    let is_worktree = repo_root.join(".git").is_file();

    let (added_lines, deleted_lines) = if dirty_count > 0 {
        inspect_git_numstat(path)
    } else {
        (0, 0)
    };

    Some(RepoGitStatus {
        branch,
        dirty_count,
        is_worktree,
        added_lines,
        deleted_lines,
    })
}

fn inspect_git_numstat(path: &Path) -> (usize, usize) {
    let output = match run_git_readonly_with_timeout(
        path,
        &["diff", "--numstat", "HEAD"],
        GIT_NUMSTAT_TIMEOUT,
    ) {
        Ok(out) => out,
        Err(GitError::CommandFailed(msg)) if !msg.contains("timed out") => {
            match run_git_readonly_with_timeout(
                path,
                &["diff", "--cached", "--numstat"],
                GIT_NUMSTAT_TIMEOUT,
            ) {
                Ok(out) => out,
                Err(_) => return (0, 0),
            }
        }
        Err(_) => return (0, 0),
    };
    parse_git_numstat(&output)
}

pub(crate) fn parse_git_numstat(stdout: &str) -> (usize, usize) {
    let mut added_total = 0usize;
    let mut deleted_total = 0usize;
    for line in stdout.lines() {
        let mut parts = line.split('\t');
        let Some(add_col) = parts.next() else {
            continue;
        };
        let Some(del_col) = parts.next() else {
            continue;
        };
        if let Ok(add) = add_col.trim().parse::<usize>() {
            added_total = added_total.saturating_add(add);
        }
        if let Ok(del) = del_col.trim().parse::<usize>() {
            deleted_total = deleted_total.saturating_add(del);
        }
    }
    (added_total, deleted_total)
}

fn parse_branch_header(path: &Path, header_line: &str) -> Option<String> {
    let header = header_line.strip_prefix("## ")?.trim_end();

    if let Some(branch) = header
        .strip_prefix("No commits yet on ")
        .or_else(|| header.strip_prefix("Initial commit on "))
    {
        return non_empty_trimmed(branch);
    }

    if header == "HEAD (no branch)" {
        let short_sha = run_git_readonly(path, &["rev-parse", "--short", "HEAD"])
            .and_then(|out| non_empty_trimmed(&out))
            .unwrap_or_else(|| "HEAD".to_string());
        return Some(short_sha);
    }

    parse_branch_name(header)
}

fn parse_branch_name(header: &str) -> Option<String> {
    let mut branch = header.split("...").next().unwrap_or(header);
    for marker in [" [ahead ", " [behind ", " [gone]"] {
        if let Some((prefix, _)) = branch.split_once(marker) {
            branch = prefix;
        }
    }
    non_empty_trimmed(branch)
}

fn non_empty_trimmed(value: &str) -> Option<String> {
    let trimmed = value.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

#[cfg(test)]
mod tests {
    use super::{parse_branch_header, parse_branch_name, parse_git_numstat};
    use std::path::Path;

    #[test]
    fn parses_legacy_initial_commit_header() {
        assert_eq!(
            parse_branch_header(Path::new("."), "## Initial commit on master").as_deref(),
            Some("master")
        );
    }

    #[test]
    fn parses_branch_tracking_variants() {
        assert_eq!(
            parse_branch_name("main...origin/main").as_deref(),
            Some("main")
        );
        assert_eq!(
            parse_branch_name("feat/x...origin/feat/x [ahead 2, behind 1]").as_deref(),
            Some("feat/x")
        );
        assert_eq!(
            parse_branch_name("fix/y [behind 3]").as_deref(),
            Some("fix/y")
        );
        assert_eq!(
            parse_branch_name("old-branch...origin/old-branch [gone]").as_deref(),
            Some("old-branch")
        );
        assert_eq!(parse_branch_name("stale [gone]").as_deref(), Some("stale"));
    }

    #[test]
    fn parses_numstat_and_ignores_binary_dash_entries() {
        let sample = "12\t4\tsrc/lib.rs\n-\t-\tassets/logo.png\n0\t9\tREADME.md\n";
        assert_eq!(parse_git_numstat(sample), (12, 13));
        assert_eq!(parse_git_numstat(""), (0, 0));
    }
}
