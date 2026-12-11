use std::path::Path;

pub trait WorkspaceFileEnumerator: Send + Sync {
    fn list_files(&self, root: &Path, max_entries: usize) -> Vec<String>;
}

struct IgnoreFileEnumerator;

impl WorkspaceFileEnumerator for IgnoreFileEnumerator {
    fn list_files(&self, root: &Path, max_entries: usize) -> Vec<String> {
        if max_entries == 0 || !root.is_dir() {
            return Vec::new();
        }

        let mut builder = ignore::WalkBuilder::new(root);
        builder
            .hidden(false)
            .require_git(false)
            .follow_links(false)
            .sort_by_file_path(|a, b| a.cmp(b))
            .filter_entry(|entry| entry.depth() == 0 || entry.file_name() != ".git");

        let mut files = Vec::new();
        for result in builder.build() {
            let Ok(entry) = result else {
                continue;
            };
            if entry.depth() == 0 || !entry.file_type().is_some_and(|ft| ft.is_file()) {
                continue;
            }
            let Ok(rel) = entry.path().strip_prefix(root) else {
                continue;
            };
            if rel.as_os_str().is_empty() {
                continue;
            }
            let rel_str = rel.to_string_lossy();
            if cfg!(windows) {
                files.push(rel_str.replace('\\', "/"));
            } else {
                files.push(rel_str.into_owned());
            }
            if files.len() >= max_entries {
                break;
            }
        }

        files.sort();
        files.dedup();
        files.truncate(max_entries);
        files
    }
}

pub fn list_workspace_files(root: &Path, max_entries: usize) -> Vec<String> {
    IgnoreFileEnumerator.list_files(root, max_entries)
}
