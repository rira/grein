use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::git::{run_git_readonly, run_git_readonly_with_timeout, GitError};

const GIT_NUMSTAT_TIMEOUT: Duration = Duration::from_millis(1500);
const MAX_UNTRACKED_FILES: usize = 128;
const MAX_UNTRACKED_FILE_BYTES: u64 = 2 * 1024 * 1024;
const BINARY_PROBE_BYTES: usize = 8 * 1024;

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

    let mut dirty_count = 0usize;
    let mut untracked_entries: Vec<&str> = Vec::new();
    for line in lines {
        if line.trim().is_empty() {
            continue;
        }
        dirty_count += 1;
        if let Some(entry) = line.strip_prefix("?? ") {
            untracked_entries.push(entry);
        }
    }

    let toplevel = run_git_readonly(path, &["rev-parse", "--show-toplevel"])
        .map(|out| out.trim_end_matches(['\r', '\n']).to_string())
        .filter(|out| !out.is_empty())
        .map(PathBuf::from);
    let is_worktree = toplevel
        .as_deref()
        .is_some_and(|root| root.join(".git").is_file());

    let (added_lines, deleted_lines) = if dirty_count > 0 {
        let (mut added, deleted) = inspect_git_numstat(path);
        if !untracked_entries.is_empty() {
            if let Some(repo_root) = toplevel.as_deref() {
                let untracked_added = count_untracked_lines(repo_root, &untracked_entries);
                added = added.saturating_add(untracked_added);
            }
        }
        (added, deleted)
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

fn needs_ls_files_expansion(entry: &str) -> bool {
    entry.ends_with('/') || entry.contains('"') || entry.contains('\\')
}

fn is_safe_relative_repo_path(rel: &str) -> bool {
    let path = Path::new(rel);
    if path.is_absolute() {
        return false;
    }
    let mut has_normal = false;
    for component in path.components() {
        match component {
            Component::Normal(_) => has_normal = true,
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return false,
        }
    }
    has_normal
}

fn open_regular_file_nofollow(path: &Path) -> std::io::Result<std::fs::File> {
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    opts.open(path)
}

fn count_untracked_lines(repo_root: &Path, untracked_entries: &[&str]) -> usize {
    if untracked_entries.is_empty() {
        return 0;
    }

    let Ok(canonical_repo_root) = std::fs::canonicalize(repo_root) else {
        return 0;
    };

    let expanded_raw;
    let rel_paths: Vec<&str> = if untracked_entries
        .iter()
        .any(|e| needs_ls_files_expansion(e))
    {
        match run_git_readonly_with_timeout(
            repo_root,
            &["ls-files", "--others", "--exclude-standard", "-z"],
            GIT_NUMSTAT_TIMEOUT,
        ) {
            Ok(out) => {
                expanded_raw = out;
                expanded_raw.split('\0').filter(|s| !s.is_empty()).collect()
            }
            Err(_) => return 0,
        }
    } else {
        untracked_entries.to_vec()
    };

    let mut total_lines = 0usize;
    for rel in rel_paths.into_iter().take(MAX_UNTRACKED_FILES) {
        if !is_safe_relative_repo_path(rel) {
            continue;
        }
        let full_path = repo_root.join(rel);
        let Ok(meta) = std::fs::symlink_metadata(&full_path) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.file_type().is_file() {
            continue;
        }
        if meta.len() == 0 || meta.len() > MAX_UNTRACKED_FILE_BYTES {
            continue;
        }
        let Ok(canonical_full) = std::fs::canonicalize(&full_path) else {
            continue;
        };
        if !canonical_full.starts_with(&canonical_repo_root) {
            continue;
        }
        let Ok(file) = open_regular_file_nofollow(&full_path) else {
            continue;
        };
        let Ok(file_meta) = file.metadata() else {
            continue;
        };
        if !file_meta.file_type().is_file()
            || file_meta.len() == 0
            || file_meta.len() > MAX_UNTRACKED_FILE_BYTES
        {
            continue;
        }
        let mut bytes = Vec::with_capacity(file_meta.len().min(MAX_UNTRACKED_FILE_BYTES) as usize);
        if file
            .take(MAX_UNTRACKED_FILE_BYTES.saturating_add(1))
            .read_to_end(&mut bytes)
            .is_err()
        {
            continue;
        }
        if bytes.is_empty() || bytes.len() as u64 > MAX_UNTRACKED_FILE_BYTES {
            continue;
        }
        let probe_len = bytes.len().min(BINARY_PROBE_BYTES);
        if bytes[..probe_len].contains(&0) {
            continue;
        }
        total_lines = total_lines.saturating_add(count_text_lines(&bytes));
    }
    total_lines
}

fn count_text_lines(bytes: &[u8]) -> usize {
    if bytes.is_empty() {
        return 0;
    }
    let newlines = bytes.iter().filter(|&&b| b == b'\n').count();
    if bytes.last() == Some(&b'\n') {
        newlines
    } else {
        newlines.saturating_add(1)
    }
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
    use super::{
        count_text_lines, count_untracked_lines, inspect_git_status, is_safe_relative_repo_path,
        needs_ls_files_expansion, parse_branch_header, parse_branch_name, parse_git_numstat,
        MAX_UNTRACKED_FILES,
    };
    use std::path::Path;
    use std::process::Command;
    use tempfile::TempDir;

    fn run_git(dir: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .env("GIT_TERMINAL_PROMPT", "0")
            .output()
            .expect("execute git");
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    fn init_repo_with_commit(files: &[(&str, &str)]) -> TempDir {
        let dir = TempDir::new().expect("create tempdir");
        run_git(dir.path(), &["init"]);
        run_git(dir.path(), &["config", "user.name", "Test User"]);
        run_git(dir.path(), &["config", "user.email", "test@example.com"]);
        for (rel, contents) in files {
            let full = dir.path().join(rel);
            if let Some(parent) = full.parent() {
                std::fs::create_dir_all(parent).expect("create parent dirs");
            }
            std::fs::write(&full, contents).expect("write initial file");
        }
        run_git(dir.path(), &["add", "."]);
        run_git(dir.path(), &["commit", "-m", "initial"]);
        dir
    }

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

    #[test]
    fn count_text_lines_handles_empty_and_no_trailing_newline() {
        assert_eq!(count_text_lines(b""), 0);
        assert_eq!(count_text_lines(b"\n"), 1);
        assert_eq!(count_text_lines(b"hello"), 1);
        assert_eq!(count_text_lines(b"hello\n"), 1);
        assert_eq!(count_text_lines(b"a\nb\nc"), 3);
        assert_eq!(count_text_lines(b"a\nb\nc\n"), 3);
    }

    #[test]
    fn detects_when_ls_files_expansion_is_needed() {
        assert!(!needs_ls_files_expansion("src/main.rs"));
        assert!(!needs_ls_files_expansion("dir with spaces/file.txt"));
        assert!(needs_ls_files_expansion("untracked_dir/"));
        assert!(needs_ls_files_expansion("\"quoted/file.txt\""));
        assert!(needs_ls_files_expansion("escaped\\file.txt"));
    }

    #[test]
    fn inspect_git_status_clean_repo_fast_path() {
        let repo = init_repo_with_commit(&[("README.md", "hello\nworld\n")]);
        let status = inspect_git_status(repo.path()).expect("inspect clean repo");
        assert_eq!(status.dirty_count, 0);
        assert_eq!(status.added_lines, 0);
        assert_eq!(status.deleted_lines, 0);
        assert!(!status.is_worktree);
    }

    #[test]
    fn inspect_git_status_counts_tracked_and_untracked_text_files() {
        let repo = init_repo_with_commit(&[("tracked.txt", "one\ntwo\n")]);
        std::fs::write(repo.path().join("tracked.txt"), "one\nthree\nfour\n")
            .expect("modify tracked");
        std::fs::write(repo.path().join("notes.txt"), "a\nb\nc").expect("write untracked");

        let status = inspect_git_status(repo.path()).expect("inspect dirty repo");
        assert_eq!(status.dirty_count, 2);
        assert_eq!(status.added_lines, 5);
        assert_eq!(status.deleted_lines, 1);

        let staged = run_git(repo.path(), &["diff", "--cached", "--name-only"]);
        assert!(staged.trim().is_empty(), "git index must remain untouched");
    }

    #[test]
    fn inspect_git_status_expands_untracked_subdirectory() {
        let repo = init_repo_with_commit(&[("base.txt", "base\n")]);
        let sub_deep = repo.path().join("sub/deep");
        std::fs::create_dir_all(&sub_deep).expect("create untracked subdir");
        std::fs::write(sub_deep.join("one.txt"), "1\n2\n").expect("write nested file");
        std::fs::write(repo.path().join("sub/two.txt"), "3\n4\n5\n").expect("write sub file");

        let status = inspect_git_status(repo.path()).expect("inspect untracked subdir");
        assert_eq!(status.dirty_count, 1);
        assert_eq!(status.added_lines, 5);
        assert_eq!(status.deleted_lines, 0);
    }

    #[test]
    fn inspect_git_status_skips_binary_untracked_file() {
        let repo = init_repo_with_commit(&[("base.txt", "base\n")]);
        std::fs::write(repo.path().join("blob.bin"), b"PNG\x00\x01\x02\nline2\n")
            .expect("write binary file");
        std::fs::write(repo.path().join("text.txt"), b"hello\nworld\n").expect("write text file");

        let status = inspect_git_status(repo.path()).expect("inspect binary + text");
        assert_eq!(status.dirty_count, 2);
        assert_eq!(status.added_lines, 2);
        assert_eq!(status.deleted_lines, 0);
    }

    #[test]
    fn rejects_unsafe_relative_repo_paths() {
        assert!(is_safe_relative_repo_path("src/lib.rs"));
        assert!(is_safe_relative_repo_path("./notes.txt"));
        assert!(!is_safe_relative_repo_path(""));
        assert!(!is_safe_relative_repo_path("."));
        assert!(!is_safe_relative_repo_path("/etc/passwd"));
        assert!(!is_safe_relative_repo_path("../secret.txt"));
        assert!(!is_safe_relative_repo_path("sub/../../secret.txt"));

        let dir = TempDir::new().expect("create tempdir");
        assert_eq!(
            count_untracked_lines(dir.path(), &["/etc/passwd", "../outside.txt"]),
            0
        );
        assert_eq!(MAX_UNTRACKED_FILES, 128);
    }
}
