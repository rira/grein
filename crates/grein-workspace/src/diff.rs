use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

const MAX_DIFF_FILE_BYTES: usize = 2 * 1024 * 1024;
const MAX_TOTAL_DIFF_BYTES: usize = 8 * 1024 * 1024;
const MAX_TOTAL_DIFF_FILES: usize = 500;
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

fn check_diff_control(deadline: Option<Instant>, cancel: Option<&AtomicBool>) -> io::Result<()> {
    if cancel.is_some_and(|flag| flag.load(Ordering::SeqCst)) {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "shadow diff cancelled",
        ));
    }
    if deadline.is_some_and(|d| Instant::now() >= d) {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "shadow diff deadline exceeded",
        ));
    }
    Ok(())
}

fn collect_all_relative_files(
    dir: &Path,
    exclude_paths: &[PathBuf],
) -> io::Result<BTreeSet<PathBuf>> {
    collect_all_relative_files_cancellable(dir, exclude_paths, None, None)
}

fn collect_all_relative_files_cancellable(
    dir: &Path,
    exclude_paths: &[PathBuf],
    deadline: Option<Instant>,
    cancel: Option<&AtomicBool>,
) -> io::Result<BTreeSet<PathBuf>> {
    check_diff_control(deadline, cancel)?;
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
            if crate::shadow::is_protected_name(entry.file_name()) {
                return false;
            }
            if entry.depth() > 0
                && entry.file_type().is_dir()
                && crate::shadow::is_skipped_shadow_dir(entry.path(), entry.file_name())
            {
                return false;
            }
            active_excludes.is_empty()
                || !crate::shadow::is_excluded(entry.path(), &active_excludes)
        });

    for entry in walker {
        check_diff_control(deadline, cancel)?;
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

fn open_nofollow_read(path: &Path) -> io::Result<File> {
    let mut opts = fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    opts.open(path)
}

fn is_symlink_open_error(err: &io::Error) -> bool {
    #[cfg(unix)]
    {
        err.raw_os_error() == Some(libc::ELOOP)
    }
    #[cfg(not(unix))]
    {
        let _ = err;
        false
    }
}

fn read_with_eintr(file: &mut File, buf: &mut [u8]) -> io::Result<usize> {
    loop {
        match file.read(buf) {
            Ok(n) => return Ok(n),
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
}

enum ReadFileOutcome {
    Bytes(Vec<u8>),
    TooLarge,
    Skipped,
}

fn read_bounded(path: &Path) -> io::Result<ReadFileOutcome> {
    read_bounded_cancellable(path, None, None)
}

fn read_bounded_cancellable(
    path: &Path,
    deadline: Option<Instant>,
    cancel: Option<&AtomicBool>,
) -> io::Result<ReadFileOutcome> {
    check_diff_control(deadline, cancel)?;
    let file = match open_nofollow_read(path) {
        Ok(f) => f,
        Err(err) if is_symlink_open_error(&err) => {
            return Ok(ReadFileOutcome::Skipped);
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Ok(ReadFileOutcome::Skipped);
        }
        Err(err) => return Err(err),
    };
    let meta = file.metadata()?;
    if !meta.file_type().is_file() {
        return Ok(ReadFileOutcome::Skipped);
    }
    if meta.len() > MAX_DIFF_FILE_BYTES as u64 {
        return Ok(ReadFileOutcome::TooLarge);
    }
    let mut limited = file.take((MAX_DIFF_FILE_BYTES as u64).saturating_add(1));
    let mut buf = Vec::with_capacity((meta.len() as usize).min(MAX_DIFF_FILE_BYTES));
    let mut chunk = [0u8; COMPARE_CHUNK_SIZE];
    loop {
        check_diff_control(deadline, cancel)?;
        match limited.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if buf.len() > MAX_DIFF_FILE_BYTES {
                    return Ok(ReadFileOutcome::TooLarge);
                }
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
    Ok(ReadFileOutcome::Bytes(buf))
}

fn files_equal(a: &Path, b: &Path) -> io::Result<bool> {
    files_equal_cancellable(a, b, None, None)
}

fn files_equal_cancellable(
    a: &Path,
    b: &Path,
    deadline: Option<Instant>,
    cancel: Option<&AtomicBool>,
) -> io::Result<bool> {
    check_diff_control(deadline, cancel)?;
    let mut file_a = match open_nofollow_read(a) {
        Ok(f) => f,
        Err(err) if err.kind() == io::ErrorKind::NotFound || is_symlink_open_error(&err) => {
            return Ok(false);
        }
        Err(err) => return Err(err),
    };
    let mut file_b = match open_nofollow_read(b) {
        Ok(f) => f,
        Err(err) if err.kind() == io::ErrorKind::NotFound || is_symlink_open_error(&err) => {
            return Ok(false);
        }
        Err(err) => return Err(err),
    };
    let meta_a = file_a.metadata()?;
    let meta_b = file_b.metadata()?;
    if !meta_a.file_type().is_file() || !meta_b.file_type().is_file() {
        return Ok(false);
    }
    if meta_a.len() != meta_b.len() {
        return Ok(false);
    }
    let mut buf_a = vec![0u8; COMPARE_CHUNK_SIZE];
    let mut buf_b = vec![0u8; COMPARE_CHUNK_SIZE];
    loop {
        check_diff_control(deadline, cancel)?;
        let na = read_with_eintr(&mut file_a, &mut buf_a)?;
        if na == 0 {
            return Ok(true);
        }
        let mut total_b = 0usize;
        while total_b < na {
            check_diff_control(deadline, cancel)?;
            let nb = read_with_eintr(&mut file_b, &mut buf_b[total_b..na])?;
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

pub fn has_dirty_files(
    primary: &Path,
    shadow: &Path,
    exclude_paths: &[PathBuf],
) -> io::Result<bool> {
    let primary_files = collect_all_relative_files(primary, exclude_paths)?;
    let shadow_files = collect_all_relative_files(shadow, exclude_paths)?;
    for rel_path in primary_files.union(&shadow_files) {
        if !primary_files.contains(rel_path)
            || !shadow_files.contains(rel_path)
            || !files_equal(&primary.join(rel_path), &shadow.join(rel_path))?
        {
            return Ok(true);
        }
    }
    Ok(false)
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
    compute_directory_diff_stats_with_excludes_cancellable(
        primary,
        shadow,
        exclude_paths,
        None,
        None,
    )
}

pub(crate) fn compute_directory_diff_stats_with_excludes_cancellable(
    primary: &Path,
    shadow: &Path,
    exclude_paths: &[PathBuf],
    deadline: Option<Instant>,
    cancel: Option<&AtomicBool>,
) -> io::Result<(usize, usize, usize)> {
    let primary_files =
        collect_all_relative_files_cancellable(primary, exclude_paths, deadline, cancel)?;
    let shadow_files =
        collect_all_relative_files_cancellable(shadow, exclude_paths, deadline, cancel)?;
    let all_files: BTreeSet<_> = primary_files.union(&shadow_files).cloned().collect();

    let mut files_changed = 0usize;
    let mut insertions = 0usize;
    let mut deletions = 0usize;

    for rel_path in all_files {
        check_diff_control(deadline, cancel)?;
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
        if in_primary
            && in_shadow
            && p_len == s_len
            && files_equal_cancellable(&p_path, &s_path, deadline, cancel)?
        {
            continue;
        }

        if p_len.is_some_and(|l| l > MAX_DIFF_FILE_BYTES as u64)
            || s_len.is_some_and(|l| l > MAX_DIFF_FILE_BYTES as u64)
        {
            files_changed = files_changed.saturating_add(1);
            continue;
        }

        let p_bytes = if in_primary {
            match read_bounded_cancellable(&p_path, deadline, cancel)? {
                ReadFileOutcome::Bytes(b) => Some(b),
                ReadFileOutcome::TooLarge => None,
                ReadFileOutcome::Skipped => continue,
            }
        } else {
            Some(Vec::new())
        };
        let s_bytes = if in_shadow {
            match read_bounded_cancellable(&s_path, deadline, cancel)? {
                ReadFileOutcome::Bytes(b) => Some(b),
                ReadFileOutcome::TooLarge => None,
                ReadFileOutcome::Skipped => continue,
            }
        } else {
            Some(Vec::new())
        };

        files_changed = files_changed.saturating_add(1);
        let (Some(p_bytes), Some(s_bytes)) = (p_bytes, s_bytes) else {
            continue;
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
    compute_directory_diff_with_excludes(primary, shadow, &[]).map(|(diff, _)| diff)
}

pub fn compute_directory_diff_with_excludes(
    primary: &Path,
    shadow: &Path,
    exclude_paths: &[PathBuf],
) -> io::Result<(String, bool)> {
    compute_directory_diff_with_differ(primary, shadow, exclude_paths, &SimilarTextDiffer)
}

pub fn compute_directory_diff_with_differ(
    primary: &Path,
    shadow: &Path,
    exclude_paths: &[PathBuf],
    differ: &dyn TextDiffer,
) -> io::Result<(String, bool)> {
    let primary_files = collect_all_relative_files(primary, exclude_paths)?;
    let shadow_files = collect_all_relative_files(shadow, exclude_paths)?;
    let all_files: BTreeSet<_> = primary_files.union(&shadow_files).cloned().collect();

    let mut diff_output = String::new();
    let mut emitted_files = 0usize;
    let mut truncated = false;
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
        let mut append_omitted = |out: &mut String, count: &mut usize| -> bool {
            truncated = true;
            let line = format!(
                "--- a/{rel_str}\n+++ b/{rel_str}\n@@ -0,0 +0,0 @@\n... (diff omitted: file exceeds {MAX_DIFF_FILE_BYTES} byte limit)\n"
            );
            if *count >= MAX_TOTAL_DIFF_FILES
                || out.len().saturating_add(line.len()) > MAX_TOTAL_DIFF_BYTES
            {
                out.push_str(&format!(
                    "... (diff truncated: exceeded {MAX_TOTAL_DIFF_FILES} files or {MAX_TOTAL_DIFF_BYTES} byte limit)\n"
                ));
                return true;
            }
            out.push_str(&line);
            *count += 1;
            false
        };
        if p_len.is_some_and(|l| l > MAX_DIFF_FILE_BYTES as u64)
            || s_len.is_some_and(|l| l > MAX_DIFF_FILE_BYTES as u64)
        {
            if in_primary && in_shadow && p_len == s_len && files_equal(&p_path, &s_path)? {
                continue;
            }
            if append_omitted(&mut diff_output, &mut emitted_files) {
                break;
            }
            continue;
        }

        let p_bytes = if in_primary {
            match read_bounded(&p_path)? {
                ReadFileOutcome::Bytes(b) => b,
                ReadFileOutcome::TooLarge => {
                    if append_omitted(&mut diff_output, &mut emitted_files) {
                        break;
                    }
                    continue;
                }
                ReadFileOutcome::Skipped => continue,
            }
        } else {
            Vec::new()
        };
        let s_bytes = if in_shadow {
            match read_bounded(&s_path)? {
                ReadFileOutcome::Bytes(b) => b,
                ReadFileOutcome::TooLarge => {
                    if append_omitted(&mut diff_output, &mut emitted_files) {
                        break;
                    }
                    continue;
                }
                ReadFileOutcome::Skipped => continue,
            }
        } else {
            Vec::new()
        };

        if in_primary && in_shadow && p_bytes == s_bytes {
            continue;
        }

        if emitted_files >= MAX_TOTAL_DIFF_FILES || diff_output.len() >= MAX_TOTAL_DIFF_BYTES {
            diff_output.push_str(&format!(
                "... (diff truncated: exceeded {MAX_TOTAL_DIFF_FILES} files or {MAX_TOTAL_DIFF_BYTES} byte limit)\n"
            ));
            truncated = true;
            break;
        }
        emitted_files += 1;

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
                let chunk = differ.compute_unified_diff(&rel_str, p_text, s_text);
                if diff_output.len().saturating_add(chunk.len()) > MAX_TOTAL_DIFF_BYTES {
                    let remaining = MAX_TOTAL_DIFF_BYTES.saturating_sub(diff_output.len());
                    let mut end = remaining.min(chunk.len());
                    while end > 0 && !chunk.is_char_boundary(end) {
                        end -= 1;
                    }
                    diff_output.push_str(&chunk[..end]);
                    diff_output.push_str(&format!(
                        "\n... (diff truncated: exceeded {MAX_TOTAL_DIFF_BYTES} byte limit)\n"
                    ));
                    truncated = true;
                    break;
                }
                diff_output.push_str(&chunk);
            }
            _ => {
                diff_output.push_str(&format!(
                    "Binary files a/{rel_str} and b/{rel_str} differ\n"
                ));
            }
        }
    }
    Ok((diff_output, truncated))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn has_dirty_files_early_exits_on_first_change() {
        let temp = TempDir::new().expect("tempdir");
        let a = temp.path().join("a");
        let b = temp.path().join("b");
        fs::create_dir_all(&a).expect("mkdir a");
        fs::create_dir_all(&b).expect("mkdir b");
        fs::write(a.join("f.txt"), "same\n").expect("write a");
        fs::write(b.join("f.txt"), "same\n").expect("write b");
        assert!(!has_dirty_files(&a, &b, &[]).expect("clean check"));

        fs::write(b.join("f.txt"), "changed\n").expect("edit b");
        assert!(has_dirty_files(&a, &b, &[]).expect("dirty check"));
    }

    #[test]
    fn compute_directory_diff_bounds_total_files() {
        struct StubDiffer;
        impl TextDiffer for StubDiffer {
            fn compute_unified_diff(&self, file_path: &str, _old: &str, _new: &str) -> String {
                format!("--- a/{file_path}\n+++ b/{file_path}\n")
            }
        }

        let temp = TempDir::new().expect("tempdir");
        let a = temp.path().join("a");
        let b = temp.path().join("b");
        fs::create_dir_all(&a).expect("mkdir a");
        fs::create_dir_all(&b).expect("mkdir b");
        for idx in 0..(MAX_TOTAL_DIFF_FILES + 5) {
            fs::write(b.join(format!("f-{idx:04}.txt")), "x\n").expect("write file");
        }
        let (diff, truncated) =
            compute_directory_diff_with_differ(&a, &b, &[], &StubDiffer).expect("bounded diff");
        assert!(truncated);
        assert!(diff.contains("diff truncated"));
    }

    #[cfg(unix)]
    #[test]
    fn read_bounded_skips_symlink_instead_of_treating_as_empty() {
        use std::os::unix::fs::symlink;

        let temp = TempDir::new().expect("tempdir");
        let target = temp.path().join("target.txt");
        let link = temp.path().join("link.txt");
        fs::write(&target, "secret\n").expect("write target");
        symlink(&target, &link).expect("create symlink");
        assert!(matches!(
            read_bounded(&link).expect("read symlink"),
            ReadFileOutcome::Skipped
        ));
    }

    #[test]
    fn diff_skips_grein_staging_entries_consistently_with_shadow() {
        let temp = TempDir::new().expect("tempdir");
        let a = temp.path().join("a");
        let b = temp.path().join("b");
        fs::create_dir_all(&a).expect("mkdir a");
        fs::create_dir_all(&b).expect("mkdir b");
        fs::create_dir_all(b.join(".grein-staging-abc123")).expect("mkdir staging dir");
        fs::write(b.join(".grein-staging-abc123/tmp.txt"), "staging\n").expect("write staging");
        fs::write(b.join(".grein-staging-file"), "staging-file\n").expect("write staging file");

        assert!(!has_dirty_files(&a, &b, &[]).expect("has_dirty_files"));
        assert_eq!(
            count_dirty_files(&a, &b, &[]).expect("count_dirty_files"),
            0
        );
        assert_eq!(
            compute_directory_diff_stats_with_excludes(&a, &b, &[]).expect("stats"),
            (0, 0, 0)
        );
    }

    #[test]
    fn diff_stats_cancellable_honors_cancel_and_deadline() {
        let temp = TempDir::new().expect("tempdir");
        let a = temp.path().join("a");
        let b = temp.path().join("b");
        fs::create_dir_all(&a).expect("mkdir a");
        fs::create_dir_all(&b).expect("mkdir b");
        fs::write(b.join("f.txt"), "hello\n").expect("write");

        let cancelled = AtomicBool::new(true);
        let cancel_err = compute_directory_diff_stats_with_excludes_cancellable(
            &a,
            &b,
            &[],
            None,
            Some(&cancelled),
        )
        .expect_err("expected cancellation error");
        assert_eq!(cancel_err.kind(), io::ErrorKind::Interrupted);

        let expired = Instant::now() - std::time::Duration::from_millis(1);
        let timeout_err = compute_directory_diff_stats_with_excludes_cancellable(
            &a,
            &b,
            &[],
            Some(expired),
            None,
        )
        .expect_err("expected deadline timeout");
        assert_eq!(timeout_err.kind(), io::ErrorKind::TimedOut);
    }
}
