use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

const MAX_DIFF_FILE_BYTES: usize = 2 * 1024 * 1024;
const COMPARE_CHUNK_SIZE: usize = 65_536;

pub trait TextDiffer: Send + Sync {
    fn compute_unified_diff(&self, file_path: &str, old_content: &str, new_content: &str)
        -> String;
}

struct SimilarTextDiffer;

impl TextDiffer for SimilarTextDiffer {
    fn compute_unified_diff(
        &self,
        file_path: &str,
        old_content: &str,
        new_content: &str,
    ) -> String {
        let old_header = format!("a/{file_path}");
        let new_header = format!("b/{file_path}");
        similar::TextDiff::from_lines(old_content, new_content)
            .unified_diff()
            .context_radius(3)
            .header(&old_header, &new_header)
            .to_string()
    }
}

fn collect_all_relative_files(
    dir: &Path,
    exclude_paths: &[PathBuf],
) -> io::Result<BTreeSet<PathBuf>> {
    let mut set = BTreeSet::new();
    if !dir.is_dir() {
        return Ok(set);
    }
    let dir_canon = fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    let active_excludes: Vec<PathBuf> = if exclude_paths.is_empty() {
        Vec::new()
    } else {
        let mut expanded = Vec::with_capacity(exclude_paths.len() * 2);
        for ex in exclude_paths {
            let ex_canon = fs::canonicalize(ex).unwrap_or_else(|_| ex.clone());
            let covers_dir = dir == ex.as_path()
                || dir.starts_with(ex)
                || dir_canon == *ex
                || dir_canon.starts_with(ex)
                || dir_canon == ex_canon
                || dir_canon.starts_with(&ex_canon);
            if !covers_dir {
                expanded.push(ex.clone());
                if ex_canon != *ex {
                    expanded.push(ex_canon);
                }
            }
        }
        expanded
    };

    let walker = walkdir::WalkDir::new(&dir_canon)
        .follow_links(false)
        .into_iter()
        .filter_entry(|entry| {
            if entry.depth() == 0 {
                return true;
            }
            if entry.file_type().is_symlink() {
                return false;
            }
            if let Some(name) = entry.file_name().to_str() {
                if name == ".git" || name == crate::shadow::SHADOW_META_FILE {
                    return false;
                }
            }
            if !active_excludes.is_empty()
                && crate::shadow::is_excluded(entry.path(), &active_excludes)
            {
                return false;
            }
            true
        });

    for entry in walker {
        let entry = entry?;
        if entry.depth() > 0 && entry.file_type().is_file() {
            if let Ok(rel) = entry.path().strip_prefix(&dir_canon) {
                set.insert(rel.to_path_buf());
            }
        }
    }
    Ok(set)
}

/// Returns the text of `bytes` when it is valid UTF-8 without NUL bytes.
fn as_text(bytes: &[u8]) -> Option<&str> {
    if bytes.contains(&0u8) {
        return None;
    }
    std::str::from_utf8(bytes).ok()
}

fn regular_file_len(path: &Path) -> io::Result<Option<u64>> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_file() => Ok(Some(meta.len())),
        Ok(_) => Ok(None),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

fn read_or_empty(path: &Path) -> io::Result<Vec<u8>> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_file() => fs::read(path),
        Ok(_) => Ok(Vec::new()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(err) => Err(err),
    }
}

fn files_equal(a: &Path, b: &Path) -> io::Result<bool> {
    let (Some(len_a), Some(len_b)) = (regular_file_len(a)?, regular_file_len(b)?) else {
        return Ok(false);
    };
    if len_a != len_b {
        return Ok(false);
    }
    let mut file_a = File::open(a)?;
    let mut file_b = File::open(b)?;
    let mut buf_a = vec![0u8; COMPARE_CHUNK_SIZE];
    let mut buf_b = vec![0u8; COMPARE_CHUNK_SIZE];
    loop {
        let na = file_a.read(&mut buf_a)?;
        if na == 0 {
            return Ok(true);
        }
        let mut total_b = 0usize;
        while total_b < na {
            let nb = file_b.read(&mut buf_b[total_b..na])?;
            if nb == 0 {
                return Ok(false);
            }
            total_b += nb;
        }
        if buf_a[..na] != buf_b[..na] {
            return Ok(false);
        }
    }
}

pub(crate) fn compute_directory_restore_counts(
    current_dir: &Path,
    snapshot_dir: &Path,
    exclude_paths: &[PathBuf],
) -> io::Result<(usize, usize)> {
    let current_files = collect_all_relative_files(current_dir, exclude_paths)?;
    let snapshot_files = collect_all_relative_files(snapshot_dir, exclude_paths)?;
    let mut files_restored = 0usize;
    let mut files_removed = 0usize;
    for rel in &snapshot_files {
        if !current_files.contains(rel)
            || !files_equal(&current_dir.join(rel), &snapshot_dir.join(rel))?
        {
            files_restored = files_restored.saturating_add(1);
        }
    }
    for rel in &current_files {
        if !snapshot_files.contains(rel) {
            files_removed = files_removed.saturating_add(1);
        }
    }
    Ok((files_restored, files_removed))
}

pub fn count_dirty_files(
    primary: &Path,
    shadow: &Path,
    exclude_paths: &[PathBuf],
) -> io::Result<usize> {
    let primary_files = collect_all_relative_files(primary, exclude_paths)?;
    let shadow_files = collect_all_relative_files(shadow, exclude_paths)?;
    let mut dirty = 0usize;
    for rel_path in primary_files.union(&shadow_files) {
        if !primary_files.contains(rel_path)
            || !shadow_files.contains(rel_path)
            || !files_equal(&primary.join(rel_path), &shadow.join(rel_path))?
        {
            dirty += 1;
        }
    }
    Ok(dirty)
}

pub fn compute_directory_diff_stats_with_excludes(
    primary: &Path,
    shadow: &Path,
    exclude_paths: &[PathBuf],
) -> io::Result<(usize, usize, usize)> {
    let primary_files = collect_all_relative_files(primary, exclude_paths)?;
    let shadow_files = collect_all_relative_files(shadow, exclude_paths)?;
    let all_files: BTreeSet<_> = primary_files.union(&shadow_files).cloned().collect();

    let mut files_changed = 0usize;
    let mut insertions = 0usize;
    let mut deletions = 0usize;

    for rel_path in all_files {
        let in_primary = primary_files.contains(&rel_path);
        let in_shadow = shadow_files.contains(&rel_path);
        let p_path = primary.join(&rel_path);
        let s_path = shadow.join(&rel_path);

        let p_len = if in_primary {
            regular_file_len(&p_path)?
        } else {
            None
        };
        let s_len = if in_shadow {
            regular_file_len(&s_path)?
        } else {
            None
        };
        if in_primary && in_shadow && p_len == s_len && files_equal(&p_path, &s_path)? {
            continue;
        }

        files_changed = files_changed.saturating_add(1);

        if p_len.is_some_and(|l| l > MAX_DIFF_FILE_BYTES as u64)
            || s_len.is_some_and(|l| l > MAX_DIFF_FILE_BYTES as u64)
        {
            continue;
        }

        let p_bytes = if in_primary {
            read_or_empty(&p_path)?
        } else {
            Vec::new()
        };
        let s_bytes = if in_shadow {
            read_or_empty(&s_path)?
        } else {
            Vec::new()
        };

        if let (Some(p_text), Some(s_text)) = (as_text(&p_bytes), as_text(&s_bytes)) {
            let diff = similar::TextDiff::from_lines(p_text, s_text);
            for change in diff.iter_all_changes() {
                match change.tag() {
                    similar::ChangeTag::Insert => {
                        insertions = insertions.saturating_add(1);
                    }
                    similar::ChangeTag::Delete => {
                        deletions = deletions.saturating_add(1);
                    }
                    similar::ChangeTag::Equal => {}
                }
            }
        }
    }

    Ok((files_changed, insertions, deletions))
}

pub fn compute_directory_diff(primary: &Path, shadow: &Path) -> io::Result<String> {
    compute_directory_diff_with_excludes(primary, shadow, &[])
}

pub fn compute_directory_diff_with_excludes(
    primary: &Path,
    shadow: &Path,
    exclude_paths: &[PathBuf],
) -> io::Result<String> {
    compute_directory_diff_with_differ(primary, shadow, exclude_paths, &SimilarTextDiffer)
}

pub fn compute_directory_diff_with_differ(
    primary: &Path,
    shadow: &Path,
    exclude_paths: &[PathBuf],
    differ: &dyn TextDiffer,
) -> io::Result<String> {
    let primary_files = collect_all_relative_files(primary, exclude_paths)?;
    let shadow_files = collect_all_relative_files(shadow, exclude_paths)?;
    let all_files: BTreeSet<_> = primary_files.union(&shadow_files).cloned().collect();

    let mut diff_output = String::new();
    for rel_path in all_files {
        let in_primary = primary_files.contains(&rel_path);
        let in_shadow = shadow_files.contains(&rel_path);
        let p_path = primary.join(&rel_path);
        let s_path = shadow.join(&rel_path);

        let p_len = if in_primary {
            regular_file_len(&p_path)?
        } else {
            None
        };
        let s_len = if in_shadow {
            regular_file_len(&s_path)?
        } else {
            None
        };
        let rel_str = rel_path.to_string_lossy();
        if p_len.is_some_and(|l| l > MAX_DIFF_FILE_BYTES as u64)
            || s_len.is_some_and(|l| l > MAX_DIFF_FILE_BYTES as u64)
        {
            if in_primary && in_shadow && p_len == s_len && files_equal(&p_path, &s_path)? {
                continue;
            }
            diff_output.push_str(&format!(
                "--- a/{rel_str}\n+++ b/{rel_str}\n@@ -0,0 +0,0 @@\n... (diff omitted: file exceeds {MAX_DIFF_FILE_BYTES} byte limit)\n"
            ));
            continue;
        }

        let p_bytes = if in_primary {
            read_or_empty(&p_path)?
        } else {
            Vec::new()
        };
        let s_bytes = if in_shadow {
            read_or_empty(&s_path)?
        } else {
            Vec::new()
        };

        if in_primary && in_shadow && p_bytes == s_bytes {
            continue;
        }

        if (!in_primary || !in_shadow) && p_bytes.is_empty() && s_bytes.is_empty() {
            if !in_primary {
                diff_output.push_str(&format!("--- /dev/null\n+++ b/{rel_str}\n"));
            } else {
                diff_output.push_str(&format!("--- a/{rel_str}\n+++ /dev/null\n"));
            }
            continue;
        }

        match (as_text(&p_bytes), as_text(&s_bytes)) {
            (Some(p_text), Some(s_text)) => {
                diff_output.push_str(&differ.compute_unified_diff(&rel_str, p_text, s_text));
            }
            _ => {
                diff_output.push_str(&format!(
                    "Binary files a/{rel_str} and b/{rel_str} differ\n"
                ));
            }
        }
    }
    Ok(diff_output)
}
