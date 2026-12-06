use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

const MAX_DIFF_FILE_BYTES: usize = 2 * 1024 * 1024;
const MAX_LCS_CELLS: usize = 4_000_000;
const COMPARE_CHUNK_SIZE: usize = 65_536;

fn compute_file_diff(file_path_str: &str, old_content: &str, new_content: &str) -> String {
    let old_lines: Vec<&str> = old_content.lines().collect();
    let new_lines: Vec<&str> = new_content.lines().collect();

    let n = old_lines.len();
    let m = new_lines.len();
    if old_content.len() > MAX_DIFF_FILE_BYTES
        || new_content.len() > MAX_DIFF_FILE_BYTES
        || n.saturating_mul(m) > MAX_LCS_CELLS
    {
        return format!(
            "--- a/{file_path_str}\n+++ b/{file_path_str}\n@@ -1,{n} +1,{m} @@\n... (diff omitted: {n} -> {m} lines exceeds diff size limit)\n"
        );
    }
    let mut dp = vec![vec![0usize; m + 1]; n + 1];
    for i in 0..n {
        for j in 0..m {
            if old_lines[i] == new_lines[j] {
                dp[i + 1][j + 1] = dp[i][j] + 1;
            } else {
                dp[i + 1][j + 1] = dp[i + 1][j].max(dp[i][j + 1]);
            }
        }
    }

    let mut diff = Vec::new();
    let mut i = n;
    let mut j = m;
    while i > 0 || j > 0 {
        if i > 0 && j > 0 && old_lines[i - 1] == new_lines[j - 1] {
            diff.push((' ', old_lines[i - 1]));
            i -= 1;
            j -= 1;
        } else if j > 0 && (i == 0 || dp[i][j - 1] >= dp[i - 1][j]) {
            diff.push(('+', new_lines[j - 1]));
            j -= 1;
        } else if i > 0 && (j == 0 || dp[i][j - 1] < dp[i - 1][j]) {
            diff.push(('-', old_lines[i - 1]));
            i -= 1;
        }
    }
    diff.reverse();

    let mut out = String::new();
    out.push_str(&format!("--- a/{}\n", file_path_str));
    out.push_str(&format!("+++ b/{}\n", file_path_str));
    out.push_str(&format!("@@ -1,{} +1,{} @@\n", n, m));
    for (op, line) in diff {
        out.push(op);
        out.push_str(line);
        out.push('\n');
    }
    out
}

fn collect_all_relative_files(
    dir: &Path,
    exclude_paths: &[PathBuf],
) -> io::Result<BTreeSet<PathBuf>> {
    let mut set = BTreeSet::new();
    if !dir.exists() {
        return Ok(set);
    }
    let active_excludes: Vec<PathBuf> = if exclude_paths.is_empty() {
        Vec::new()
    } else {
        let dir_canon = fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
        exclude_paths
            .iter()
            .filter(|ex| {
                let ex_canon = fs::canonicalize(ex).unwrap_or_else(|_| (*ex).clone());
                !(dir == ex.as_path()
                    || dir.starts_with(ex)
                    || dir_canon == **ex
                    || dir_canon.starts_with(ex)
                    || dir_canon == ex_canon
                    || dir_canon.starts_with(&ex_canon))
            })
            .cloned()
            .collect()
    };
    fn walk(
        base: &Path,
        cur: &Path,
        set: &mut BTreeSet<PathBuf>,
        exclude_paths: &[PathBuf],
    ) -> io::Result<()> {
        for entry in fs::read_dir(cur)? {
            let entry = entry?;
            let path = entry.path();
            if let Some(name) = path.file_name().and_then(|s| s.to_str()) {
                if name == ".git" || name == crate::shadow::SHADOW_META_FILE {
                    continue;
                }
            }
            if !exclude_paths.is_empty() && crate::shadow::is_excluded(&path, exclude_paths) {
                continue;
            }
            let file_type = entry.file_type()?;
            if file_type.is_symlink() {
                continue;
            }
            if file_type.is_dir() {
                walk(base, &path, set, exclude_paths)?;
            } else if file_type.is_file() {
                if let Ok(rel) = path.strip_prefix(base) {
                    set.insert(rel.to_path_buf());
                }
            }
        }
        Ok(())
    }
    walk(dir, dir, &mut set, &active_excludes)?;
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

pub fn compute_directory_diff(primary: &Path, shadow: &Path) -> io::Result<String> {
    compute_directory_diff_with_excludes(primary, shadow, &[])
}

pub fn compute_directory_diff_with_excludes(
    primary: &Path,
    shadow: &Path,
    exclude_paths: &[PathBuf],
) -> io::Result<String> {
    let primary_files = collect_all_relative_files(primary, exclude_paths)?;
    let shadow_files = collect_all_relative_files(shadow, exclude_paths)?;
    let all_files: BTreeSet<_> = primary_files.union(&shadow_files).cloned().collect();

    let mut diff_output = String::new();
    for rel_path in all_files {
        let p_path = primary.join(&rel_path);
        let s_path = shadow.join(&rel_path);
        if primary_files.contains(&rel_path)
            && shadow_files.contains(&rel_path)
            && files_equal(&p_path, &s_path)?
        {
            continue;
        }

        let p_len = regular_file_len(&p_path)?.unwrap_or(0);
        let s_len = regular_file_len(&s_path)?.unwrap_or(0);
        let rel_str = rel_path.to_string_lossy();
        if p_len > MAX_DIFF_FILE_BYTES as u64 || s_len > MAX_DIFF_FILE_BYTES as u64 {
            diff_output.push_str(&format!(
                "--- a/{rel_str}\n+++ b/{rel_str}\n@@ -0,0 +0,0 @@\n... (diff omitted: file exceeds {MAX_DIFF_FILE_BYTES} byte limit)\n"
            ));
            continue;
        }

        let p_bytes = read_or_empty(&p_path)?;
        let s_bytes = read_or_empty(&s_path)?;

        if p_bytes == s_bytes {
            continue;
        }

        match (as_text(&p_bytes), as_text(&s_bytes)) {
            (Some(p_text), Some(s_text)) => {
                diff_output.push_str(&compute_file_diff(&rel_str, p_text, s_text));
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
