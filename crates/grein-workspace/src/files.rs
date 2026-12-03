use std::path::Path;

use crate::git::run_git_readonly;

pub fn list_workspace_files(root: &Path, max_entries: usize) -> Vec<String> {
    if max_entries == 0 || !root.is_dir() {
        return Vec::new();
    }

    let Some(stdout) = run_git_readonly(
        root,
        &[
            "ls-files",
            "--cached",
            "--others",
            "--exclude-standard",
            "-z",
        ],
    ) else {
        return Vec::new();
    };

    let mut files: Vec<String> = stdout
        .split('\0')
        .filter(|entry| !entry.is_empty())
        .map(str::to_owned)
        .collect();
    files.sort();
    files.dedup();
    files.truncate(max_entries);
    files
}
