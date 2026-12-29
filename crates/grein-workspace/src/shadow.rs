use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

use crate::git::run_git_readonly;

pub const SHADOW_META_FILE: &str = ".grein-workspace.json";
pub(crate) const SHADOW_STAGING_PREFIX: &str = ".grein-staging-";
const MAX_META_FILE_BYTES: u64 = 64 * 1024;
const COPY_CHUNK_SIZE: usize = 65_536;

const SKIPPED_SHADOW_DIR_NAMES: &[&str] = &[
    "node_modules",
    "target",
    ".venv",
    "venv",
    "__pycache__",
    ".direnv",
    ".gradle",
    ".next",
    ".nuxt",
    ".svelte-kit",
    ".parcel-cache",
    ".turbo",
    ".pytest_cache",
    ".mypy_cache",
    ".ruff_cache",
    ".tox",
    ".zig-cache",
    "zig-out",
];

#[derive(Default, Clone)]
pub(crate) struct ShadowCopyOptions {
    pub(crate) max_files: Option<usize>,
    pub(crate) max_bytes: Option<u64>,
    pub(crate) deadline: Option<Instant>,
    pub(crate) cancel: Option<Arc<AtomicBool>>,
}

struct ShadowCopyBudget<'a> {
    options: &'a ShadowCopyOptions,
    files_copied: usize,
    bytes_copied: u64,
}

impl<'a> ShadowCopyBudget<'a> {
    fn new(options: &'a ShadowCopyOptions) -> Self {
        Self {
            options,
            files_copied: 0,
            bytes_copied: 0,
        }
    }

    fn check_control(&self) -> io::Result<()> {
        if self
            .options
            .cancel
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::SeqCst))
        {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "shadow snapshot cancelled",
            ));
        }
        if self
            .options
            .deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "shadow snapshot deadline exceeded",
            ));
        }
        Ok(())
    }

    fn reserve_file(&mut self, file_len: u64) -> io::Result<()> {
        self.check_control()?;
        let next_files = self.files_copied.saturating_add(1);
        if let Some(max_files) = self.options.max_files {
            if next_files > max_files {
                return Err(io::Error::other(format!(
                    "shadow snapshot exceeded max_files limit ({max_files})"
                )));
            }
        }
        let next_bytes = self.bytes_copied.saturating_add(file_len);
        if let Some(max_bytes) = self.options.max_bytes {
            if next_bytes > max_bytes {
                return Err(io::Error::other(format!(
                    "shadow snapshot exceeded max_bytes limit ({max_bytes})"
                )));
            }
        }
        self.files_copied = next_files;
        self.bytes_copied = next_bytes;
        Ok(())
    }
}

pub(crate) fn is_skipped_shadow_dir(path: &Path, name: &std::ffi::OsStr) -> bool {
    if name
        .to_str()
        .is_some_and(|s| SKIPPED_SHADOW_DIR_NAMES.contains(&s))
    {
        return true;
    }
    fs::symlink_metadata(path.join(".git")).is_ok()
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct ShadowWorkspaceMeta {
    primary_root: PathBuf,
}

fn open_nofollow_read(path: &Path) -> io::Result<fs::File> {
    let mut opts = fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    opts.open(path)
}

fn open_nofollow_create_new(path: &Path) -> io::Result<fs::File> {
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    opts.open(path)
}

fn read_all_bounded_eintr(file: fs::File, max_bytes: u64) -> io::Result<Option<Vec<u8>>> {
    let mut limited = file.take(max_bytes.saturating_add(1));
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        match limited.read(&mut chunk) {
            Ok(0) => return Ok(Some(buf)),
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if buf.len() as u64 > max_bytes {
                    return Ok(None);
                }
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
}

pub(crate) fn read_shadow_primary_root(shadow_base: &Path) -> Option<PathBuf> {
    let meta_path = shadow_base.join(SHADOW_META_FILE);
    let file = open_nofollow_read(&meta_path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.file_type().is_file() || meta.len() > MAX_META_FILE_BYTES {
        return None;
    }
    let bytes = read_all_bounded_eintr(file, MAX_META_FILE_BYTES).ok()??;
    let meta: ShadowWorkspaceMeta = serde_json::from_slice(&bytes).ok()?;
    if meta.primary_root.as_os_str().is_empty() {
        None
    } else {
        Some(meta.primary_root)
    }
}

/// Detects if running inside an active Git repository with git available in PATH.
pub fn detect_git_environment(path: impl AsRef<Path>) -> bool {
    run_git_readonly(path.as_ref(), &["rev-parse", "--is-inside-work-tree"])
        .is_some_and(|out| out.trim() == "true")
}

fn validate_thread_id(thread_id: &str) -> std::io::Result<()> {
    crate::allocator::validate_thread_id(thread_id)
        .map(|_| ())
        .map_err(|_| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("invalid shadow thread_id: {thread_id:?}"),
            )
        })
}

/// Manages an ephemeral snapshot directory in non-git environments.
pub struct ShadowSnapshot {
    primary_path: PathBuf,
    shadow_path: PathBuf,
}

impl ShadowSnapshot {
    /// Creates an ephemeral shadow snapshot handle from existing primary and shadow paths.
    pub(crate) fn from_paths(
        primary_path: impl Into<PathBuf>,
        shadow_path: impl Into<PathBuf>,
    ) -> Self {
        Self {
            primary_path: primary_path.into(),
            shadow_path: shadow_path.into(),
        }
    }

    /// Creates an ephemeral shadow directory under the XDG cache shadow dir for `primary_dir`.
    pub fn create(primary_dir: impl AsRef<Path>, thread_id: &str) -> std::io::Result<Self> {
        validate_thread_id(thread_id)?;
        let primary_ref = primary_dir.as_ref();
        let primary_canon =
            fs::canonicalize(primary_ref).unwrap_or_else(|_| primary_ref.to_path_buf());
        let shadow_base = grein_core::paths::shadow_dir_for_workspace(&primary_canon);
        Self::create_in_base(primary_ref, shadow_base, thread_id)
    }

    /// Creates an ephemeral shadow directory at `<shadow_base>/<thread_id>` and records metadata.
    pub fn create_in_base(
        primary_dir: impl AsRef<Path>,
        shadow_base: impl AsRef<Path>,
        thread_id: &str,
    ) -> std::io::Result<Self> {
        let primary_ref = primary_dir.as_ref();
        Self::create_in_base_with_meta_root(primary_ref, primary_ref, shadow_base, thread_id)
    }

    /// Creates a shadow directory at `<shadow_base>/<entry_id>` copying from `source_dir`
    /// while recording `meta_primary_root` in `.grein-workspace.json`.
    pub(crate) fn create_in_base_with_meta_root(
        source_dir: impl AsRef<Path>,
        meta_primary_root: impl AsRef<Path>,
        shadow_base: impl AsRef<Path>,
        entry_id: &str,
    ) -> std::io::Result<Self> {
        Self::create_in_base_with_meta_root_and_cache_base(
            source_dir,
            meta_primary_root,
            shadow_base,
            entry_id,
            &grein_core::paths::cache_base_dir(),
        )
    }

    pub(crate) fn create_in_base_with_meta_root_and_cache_base(
        source_dir: impl AsRef<Path>,
        meta_primary_root: impl AsRef<Path>,
        shadow_base: impl AsRef<Path>,
        entry_id: &str,
        cache_base: &Path,
    ) -> std::io::Result<Self> {
        Self::create_in_base_with_options(
            source_dir,
            meta_primary_root,
            shadow_base,
            entry_id,
            cache_base,
            &ShadowCopyOptions::default(),
        )
    }

    pub(crate) fn create_in_base_with_options(
        source_dir: impl AsRef<Path>,
        meta_primary_root: impl AsRef<Path>,
        shadow_base: impl AsRef<Path>,
        entry_id: &str,
        cache_base: &Path,
        options: &ShadowCopyOptions,
    ) -> std::io::Result<Self> {
        validate_thread_id(entry_id)?;
        let mut budget = ShadowCopyBudget::new(options);
        budget.check_control()?;
        let source_path = source_dir.as_ref().to_path_buf();
        let source_canon = fs::canonicalize(&source_path).unwrap_or_else(|_| source_path.clone());
        let meta_primary = meta_primary_root.as_ref();
        let meta_primary_canon =
            fs::canonicalize(meta_primary).unwrap_or_else(|_| meta_primary.to_path_buf());
        let shadow_base = shadow_base.as_ref().to_path_buf();
        let shadow_path = shadow_base.join(entry_id);

        fs::create_dir_all(&shadow_base)?;

        let meta = ShadowWorkspaceMeta {
            primary_root: meta_primary_canon,
        };
        let meta_bytes = serde_json::to_vec_pretty(&meta).map_err(std::io::Error::other)?;
        write_meta_atomic(&shadow_base.join(SHADOW_META_FILE), &meta_bytes)?;

        let staging_dir = tempfile::Builder::new()
            .prefix(&format!("{SHADOW_STAGING_PREFIX}{entry_id}-"))
            .tempdir_in(&shadow_base)?;

        let mut exclude_paths = build_copy_exclude_paths_with_cache_base(
            &source_canon,
            &shadow_base,
            &shadow_path,
            cache_base,
        );
        push_exclude_path(&mut exclude_paths, staging_dir.path());
        let same_fs = is_same_filesystem(&source_canon, &shadow_base);
        copy_directory_recursive(
            &source_canon,
            staging_dir.path(),
            &exclude_paths,
            same_fs,
            &mut budget,
        )?;
        budget.check_control()?;

        remove_path_if_present(&shadow_path)?;
        let staging_path = staging_dir.keep();
        if let Err(err) = fs::rename(&staging_path, &shadow_path) {
            let _ = fs::remove_dir_all(&staging_path);
            return Err(err);
        }

        Ok(Self {
            primary_path: source_path,
            shadow_path,
        })
    }

    /// Path to the ephemeral shadow snapshot directory.
    pub fn shadow_path(&self) -> &Path {
        &self.shadow_path
    }

    /// Path to the primary workspace directory.
    pub fn primary_path(&self) -> &Path {
        &self.primary_path
    }

    /// Merges verified changes (additions, modifications and deletions) from the
    /// shadow directory back to the primary directory.
    pub fn merge_back(&self) -> std::io::Result<()> {
        let primary_canon =
            fs::canonicalize(&self.primary_path).unwrap_or_else(|_| self.primary_path.clone());
        let shadow_canon =
            fs::canonicalize(&self.shadow_path).unwrap_or_else(|_| self.shadow_path.clone());
        let delete_excludes = if let Some(shadow_base) = shadow_canon.parent() {
            build_copy_exclude_paths(&primary_canon, shadow_base, &shadow_canon)
        } else {
            let mut excludes = Vec::new();
            push_exclude_path(&mut excludes, &shadow_canon);
            excludes
        };
        self.merge_back_with_excludes(&delete_excludes)
    }

    pub(crate) fn merge_back_with_excludes(
        &self,
        delete_excludes: &[PathBuf],
    ) -> std::io::Result<()> {
        let primary_canon =
            fs::canonicalize(&self.primary_path).unwrap_or_else(|_| self.primary_path.clone());
        let shadow_canon =
            fs::canonicalize(&self.shadow_path).unwrap_or_else(|_| self.shadow_path.clone());
        let same_fs = is_same_filesystem(&shadow_canon, &primary_canon);
        let default_options = ShadowCopyOptions::default();
        let mut budget = ShadowCopyBudget::new(&default_options);
        copy_directory_recursive(&shadow_canon, &primary_canon, &[], same_fs, &mut budget)?;

        let mut effective_excludes = delete_excludes.to_vec();
        if effective_excludes.is_empty() {
            if let Some(shadow_base) = shadow_canon.parent() {
                effective_excludes =
                    build_copy_exclude_paths(&primary_canon, shadow_base, &shadow_canon);
            } else {
                push_exclude_path(&mut effective_excludes, &shadow_canon);
            }
        }
        remove_deleted_entries(
            &primary_canon,
            &shadow_canon,
            &primary_canon,
            &effective_excludes,
        )?;
        Ok(())
    }

    /// Cleans up and deletes the ephemeral shadow snapshot directory.
    pub fn cleanup(&self) -> std::io::Result<()> {
        remove_path_if_present(&self.shadow_path)
    }
}

fn remove_path_if_present(path: &Path) -> std::io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_dir() {
                fs::remove_dir_all(path)
            } else {
                fs::remove_file(path)
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

fn write_meta_atomic(meta_path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let parent = meta_path.parent().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "meta path has no parent")
    })?;
    let mut tmp = tempfile::Builder::new()
        .prefix(&format!(".{SHADOW_META_FILE}.tmp."))
        .tempfile_in(parent)?;
    tmp.write_all(bytes)?;
    tmp.persist(meta_path).map_err(|err| err.error)?;
    Ok(())
}

pub(crate) fn is_protected_name(name: &std::ffi::OsStr) -> bool {
    name == ".git"
        || name == SHADOW_META_FILE
        || name.to_string_lossy().starts_with(SHADOW_STAGING_PREFIX)
}

fn push_exclude_path(excludes: &mut Vec<PathBuf>, path: &Path) {
    excludes.push(path.to_path_buf());
    if let Ok(canon) = fs::canonicalize(path) {
        if canon != path {
            excludes.push(canon);
        }
    }
}

pub(crate) fn build_copy_exclude_paths_with_cache_base(
    primary_canon: &Path,
    shadow_base: &Path,
    shadow_path: &Path,
    cache_base: &Path,
) -> Vec<PathBuf> {
    let mut excludes = Vec::with_capacity(6);
    push_exclude_path(&mut excludes, shadow_path);
    push_exclude_path(&mut excludes, shadow_base);
    let cache_canon = fs::canonicalize(cache_base).unwrap_or_else(|_| cache_base.to_path_buf());
    if !primary_canon.starts_with(&cache_canon) {
        push_exclude_path(&mut excludes, cache_base);
    }
    excludes
}

pub(crate) fn build_copy_exclude_paths(
    primary_canon: &Path,
    shadow_base: &Path,
    shadow_path: &Path,
) -> Vec<PathBuf> {
    build_copy_exclude_paths_with_cache_base(
        primary_canon,
        shadow_base,
        shadow_path,
        &grein_core::paths::cache_base_dir(),
    )
}

pub(crate) fn build_diff_exclude_paths_with_cache_base(
    primary_root: &Path,
    shadow_root: &Path,
    cache_base: &Path,
) -> Vec<PathBuf> {
    let primary_canon =
        fs::canonicalize(primary_root).unwrap_or_else(|_| primary_root.to_path_buf());
    let shadow_canon = fs::canonicalize(shadow_root).unwrap_or_else(|_| shadow_root.to_path_buf());
    if let Some(shadow_base) = shadow_canon.parent() {
        let mut excludes = build_copy_exclude_paths_with_cache_base(
            &primary_canon,
            shadow_base,
            &shadow_canon,
            cache_base,
        );
        if shadow_root != shadow_canon {
            push_exclude_path(&mut excludes, shadow_root);
        }
        if let Some(raw_parent) = shadow_root.parent() {
            if raw_parent != shadow_base {
                push_exclude_path(&mut excludes, raw_parent);
            }
        }
        excludes
    } else {
        let mut excludes = Vec::with_capacity(4);
        push_exclude_path(&mut excludes, shadow_root);
        let cache_canon = fs::canonicalize(cache_base).unwrap_or_else(|_| cache_base.to_path_buf());
        if !primary_canon.starts_with(&cache_canon) {
            push_exclude_path(&mut excludes, cache_base);
        }
        excludes
    }
}

pub(crate) fn is_excluded(path: &Path, exclude_paths: &[PathBuf]) -> bool {
    exclude_paths
        .iter()
        .any(|ex| path == ex || path.starts_with(ex))
}

fn is_same_filesystem(a: &Path, b: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        match (fs::metadata(a), fs::metadata(b)) {
            (Ok(ma), Ok(mb)) => ma.dev() == mb.dev(),
            _ => false,
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (a, b);
        false
    }
}

fn shadow_regular_file_exists(shadow_root: &Path, rel: &Path) -> io::Result<bool> {
    let mut cur = shadow_root.to_path_buf();
    let mut components = rel.components().peekable();
    while let Some(component) = components.next() {
        cur.push(component);
        let is_leaf = components.peek().is_none();
        match fs::symlink_metadata(&cur) {
            Ok(meta) => {
                let ft = meta.file_type();
                if ft.is_symlink() {
                    return Ok(false);
                }
                if is_leaf {
                    return Ok(ft.is_file());
                }
                if !ft.is_dir() {
                    return Ok(false);
                }
            }
            Err(err)
                if err.kind() == io::ErrorKind::NotFound
                    || err.kind() == io::ErrorKind::NotADirectory =>
            {
                return Ok(false);
            }
            Err(err) => return Err(err),
        }
    }
    Ok(false)
}

/// Removes files in `cur` (under `primary_root`) that no longer exist in the shadow
/// tree, pruning directories emptied by those removals. Returns whether anything
/// was removed beneath `cur`.
fn remove_deleted_entries(
    primary_root: &Path,
    shadow_root: &Path,
    cur: &Path,
    exclude_paths: &[PathBuf],
) -> std::io::Result<bool> {
    let mut removed_any = false;

    for entry in fs::read_dir(cur)? {
        let entry = entry?;
        if is_protected_name(&entry.file_name()) {
            continue;
        }
        let path = entry.path();
        if is_excluded(&path, exclude_paths) {
            continue;
        }
        let file_type = entry.file_type()?;

        if file_type.is_dir() {
            if is_skipped_shadow_dir(&path, &entry.file_name()) {
                continue;
            }
            let removed = remove_deleted_entries(primary_root, shadow_root, &path, exclude_paths)?;
            if removed {
                removed_any = true;
                if fs::read_dir(&path)?.next().is_none() {
                    fs::remove_dir(&path)?;
                }
            }
        } else if file_type.is_file() {
            let rel = match path.strip_prefix(primary_root) {
                Ok(rel) => rel,
                Err(_) => continue,
            };
            if !shadow_regular_file_exists(shadow_root, rel)? {
                fs::remove_file(&path)?;
                removed_any = true;
            }
        }
    }

    Ok(removed_any)
}

#[cfg(target_os = "linux")]
fn try_ficlone(src: &Path, dst: &Path) -> io::Result<bool> {
    use std::os::fd::AsRawFd;

    let src_file = open_nofollow_read(src)?;
    let src_meta = src_file.metadata()?;
    if !src_meta.file_type().is_file() {
        return Ok(false);
    }
    let dst_file = open_nofollow_create_new(dst)?;
    // SAFETY: `dst_file` and `src_file` are live, owned `File`s whose raw FDs remain valid
    // throughout this call; on Linux, `FICLONE` interprets the third argument as an integer
    // source FD (`c_int`) rather than a pointer and performs no Rust memory aliasing.
    let rc = unsafe {
        libc::ioctl(
            dst_file.as_raw_fd(),
            libc::FICLONE as _,
            src_file.as_raw_fd(),
        )
    };
    if rc == 0 {
        dst_file.set_permissions(src_meta.permissions())?;
        return Ok(true);
    }
    drop(dst_file);
    let _ = fs::remove_file(dst);
    Ok(false)
}

#[cfg(not(target_os = "linux"))]
fn try_ficlone(_src: &Path, _dst: &Path) -> io::Result<bool> {
    Ok(false)
}

fn copy_file_nofollow(src: &Path, dst: &Path, budget: &ShadowCopyBudget<'_>) -> io::Result<()> {
    let mut src_file = open_nofollow_read(src)?;
    let src_meta = src_file.metadata()?;
    if !src_meta.file_type().is_file() {
        return Ok(());
    }
    let mut dst_file = open_nofollow_create_new(dst)?;
    let copy_res = (|| -> io::Result<()> {
        let mut buf = vec![0u8; COPY_CHUNK_SIZE];
        loop {
            budget.check_control()?;
            let n = match src_file.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => return Err(err),
            };
            let mut written = 0usize;
            while written < n {
                budget.check_control()?;
                match dst_file.write(&buf[written..n]) {
                    Ok(0) => {
                        return Err(io::Error::new(
                            io::ErrorKind::WriteZero,
                            "failed to write copied file chunk",
                        ));
                    }
                    Ok(w) => written += w,
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                    Err(err) => return Err(err),
                }
            }
        }
        dst_file.set_permissions(src_meta.permissions())
    })();
    if let Err(err) = copy_res {
        drop(dst_file);
        let _ = fs::remove_file(dst);
        return Err(err);
    }
    Ok(())
}

/// Copies a single file, attempting a copy-on-write reflink clone on Linux when
/// `same_fs` is true and falling back to an `O_NOFOLLOW` copy. Never creates hard links.
fn copy_file_cow(
    src: &Path,
    dst: &Path,
    same_fs: bool,
    budget: &mut ShadowCopyBudget<'_>,
) -> std::io::Result<()> {
    let file_len = fs::symlink_metadata(src)?.len();
    budget.reserve_file(file_len)?;

    match fs::symlink_metadata(dst) {
        Ok(meta) => {
            // Remove first so existing links/targets or replaced directories are never written through.
            if meta.is_dir() {
                if is_skipped_shadow_dir(dst, dst.file_name().unwrap_or_default()) {
                    return Err(io::Error::new(
                        io::ErrorKind::AlreadyExists,
                        format!(
                            "refusing to replace skipped shadow directory: {}",
                            dst.display()
                        ),
                    ));
                }
                fs::remove_dir_all(dst)?;
            } else {
                fs::remove_file(dst)?;
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }

    if cfg!(target_os = "linux") && same_fs && try_ficlone(src, dst)? {
        return Ok(());
    }

    copy_file_nofollow(src, dst, budget)
}

fn copy_directory_recursive(
    src: &Path,
    dst: &Path,
    exclude_paths: &[PathBuf],
    same_fs: bool,
    budget: &mut ShadowCopyBudget<'_>,
) -> std::io::Result<()> {
    budget.check_control()?;
    match fs::symlink_metadata(src) {
        Ok(meta) if meta.file_type().is_dir() => {}
        Ok(_) => return Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    }
    match fs::symlink_metadata(dst) {
        Ok(meta) if !meta.is_dir() => {
            fs::remove_file(dst)?;
            fs::create_dir_all(dst)?;
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir_all(dst)?;
        }
        Err(e) => return Err(e),
        Ok(_) => {}
    }

    for entry in fs::read_dir(src)? {
        budget.check_control()?;
        let entry = entry?;
        let name = entry.file_name();

        if is_protected_name(&name) {
            continue;
        }

        let src_path = entry.path();
        if is_excluded(&src_path, exclude_paths) {
            continue;
        }

        let dst_path = dst.join(&name);
        let file_type = entry.file_type()?;

        if file_type.is_dir() {
            if is_skipped_shadow_dir(&src_path, &name) {
                continue;
            }
            if fs::symlink_metadata(&dst_path).is_ok_and(|meta| {
                meta.file_type().is_dir() && is_skipped_shadow_dir(&dst_path, &name)
            }) {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!(
                        "refusing to overwrite skipped shadow directory: {}",
                        dst_path.display()
                    ),
                ));
            }
            copy_directory_recursive(&src_path, &dst_path, exclude_paths, same_fs, budget)?;
        } else if file_type.is_file() {
            copy_file_cow(&src_path, &dst_path, same_fs, budget)?;
        }
    }

    Ok(())
}

#[cfg(test)]
#[path = "shadow_tests.rs"]
mod shadow_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[cfg(unix)]
    #[test]
    fn read_shadow_primary_root_rejects_symlink_and_oversized_meta() {
        use std::os::unix::fs::symlink;

        let temp = TempDir::new().expect("tempdir");
        let target = temp.path().join("target.json");
        fs::write(&target, r#"{"primary_root":"/tmp/ok"}"#).expect("write target");

        let link_dir = temp.path().join("link-base");
        fs::create_dir_all(&link_dir).expect("mkdir link-base");
        symlink(&target, link_dir.join(SHADOW_META_FILE)).expect("symlink meta");
        assert_eq!(read_shadow_primary_root(&link_dir), None);

        let big_dir = temp.path().join("big-base");
        fs::create_dir_all(&big_dir).expect("mkdir big-base");
        let big_payload = "x".repeat((MAX_META_FILE_BYTES as usize) + 1);
        fs::write(big_dir.join(SHADOW_META_FILE), big_payload).expect("write big meta");
        assert_eq!(read_shadow_primary_root(&big_dir), None);
    }
}
