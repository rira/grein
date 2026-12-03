use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

fn compute_file_diff(file_path_str: &str, old_content: &str, new_content: &str) -> String {
    let old_lines: Vec<&str> = old_content.lines().collect();
    let new_lines: Vec<&str> = new_content.lines().collect();

    let n = old_lines.len();
    let m = new_lines.len();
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
            if path.is_dir() {
                walk(base, &path, set, exclude_paths)?;
            } else if path.is_file() {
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

fn read_or_empty(path: &Path) -> io::Result<Vec<u8>> {
    if path.is_file() {
        fs::read(path)
    } else {
        Ok(Vec::new())
    }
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
        let p_bytes = read_or_empty(&primary.join(&rel_path))?;
        let s_bytes = read_or_empty(&shadow.join(&rel_path))?;

        if p_bytes == s_bytes {
            continue;
        }

        let rel_str = rel_path.to_string_lossy();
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
