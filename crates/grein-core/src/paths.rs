use std::fs;
use std::io;
use std::path::{Path, PathBuf};

#[path = "paths_worktree.rs"]
mod paths_worktree;
pub(crate) use paths_worktree::repo_key_matches_canonical;
pub use paths_worktree::{
    canonical_repo_root_key, default_worktrees_base_dir, expand_tilde, expand_tilde_with_home,
    resolve_default_worktrees_base_from_env, resolve_worktrees_base_from_env,
    validate_worktree_root_dir, validate_worktree_root_dir_with_home,
    validate_worktree_root_for_repo, validate_worktree_root_for_repo_with_home,
};

const FNV1A_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV1A_PRIME: u64 = 0x0100_0000_01b3;
const MAX_SLUG_LEN: usize = 32;
const MAX_RUNTIME_TAG_LEN: usize = 12;

pub(crate) fn non_empty_trimmed(val: Option<&str>) -> Option<&str> {
    val.map(str::trim).filter(|s| !s.is_empty())
}

fn sanitize_slug(raw: &str, max_len: usize) -> String {
    let mut out = String::with_capacity(raw.len().min(max_len));
    let mut prev_dash = false;
    for ch in raw.chars() {
        let mapped = if ch.is_ascii_alphanumeric() || ch == '.' || ch == '_' || ch == '-' {
            ch.to_ascii_lowercase()
        } else {
            '-'
        };
        if mapped == '-' {
            if !prev_dash && !out.is_empty() {
                out.push('-');
                prev_dash = true;
            }
        } else {
            out.push(mapped);
            prev_dash = false;
        }
    }
    let trimmed = out.trim_matches(['-', '.']);
    let capped = &trimmed[..trimmed.len().min(max_len)];
    capped.trim_matches(['-', '.']).to_string()
}

fn resolve_xdg_base(
    grein_override: Option<&str>,
    xdg_home: Option<&str>,
    home: Option<&str>,
    home_rel: &[&str],
    temp_name: &str,
) -> PathBuf {
    if let Some(dir) = non_empty_trimmed(grein_override) {
        return PathBuf::from(dir);
    }
    if let Some(xdg) = non_empty_trimmed(xdg_home) {
        return PathBuf::from(xdg).join("grein");
    }
    if let Some(home) = non_empty_trimmed(home) {
        let mut path = PathBuf::from(home);
        for part in home_rel {
            path.push(part);
        }
        return path.join("grein");
    }
    std::env::temp_dir().join(temp_name)
}

pub fn fnv1a64_hex(input: &str) -> String {
    let mut hash = FNV1A_OFFSET_BASIS;
    for byte in input.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(FNV1A_PRIME);
    }
    format!("{hash:016x}")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceKey {
    pub slug: String,
    pub hash: String,
}

impl WorkspaceKey {
    pub fn from_anchor(anchor: &Path) -> Self {
        let canon = anchor
            .canonicalize()
            .unwrap_or_else(|_| anchor.to_path_buf());
        let raw_name = canon.file_name().and_then(|n| n.to_str()).unwrap_or("");
        let sanitized = sanitize_slug(raw_name, MAX_SLUG_LEN);
        let slug = if sanitized.is_empty() {
            "workspace".to_string()
        } else {
            sanitized
        };
        let hash = fnv1a64_hex(&canon.to_string_lossy());
        Self { slug, hash }
    }

    pub fn dir_name(&self) -> String {
        format!("{}-{}", self.slug, self.hash)
    }
}

pub(crate) fn xdg_base_from_env(
    grein_override: &str,
    xdg_var: &str,
    home_var: &str,
    xdg_subpath: &[&str],
    temp_fallback: &str,
) -> PathBuf {
    let grein_val = std::env::var(grein_override).ok();
    let xdg_val = std::env::var(xdg_var).ok();
    let home_val = std::env::var(home_var).ok();
    resolve_xdg_base(
        grein_val.as_deref(),
        xdg_val.as_deref(),
        home_val.as_deref(),
        xdg_subpath,
        temp_fallback,
    )
}

pub fn resolve_state_base_from_env(
    grein_state: Option<&str>,
    xdg_state: Option<&str>,
    home: Option<&str>,
) -> PathBuf {
    resolve_xdg_base(
        grein_state,
        xdg_state,
        home,
        &[".local", "state"],
        "grein-state",
    )
}

pub fn state_base_dir() -> PathBuf {
    xdg_base_from_env(
        "GREIN_STATE_DIR",
        "XDG_STATE_HOME",
        "HOME",
        &[".local", "state"],
        "grein-state",
    )
}

pub fn resolve_runtime_base_from_env(
    grein_runtime: Option<&str>,
    xdg_runtime: Option<&str>,
    uid_or_user: Option<&str>,
    home: Option<&str>,
) -> PathBuf {
    if let Some(dir) = non_empty_trimmed(grein_runtime) {
        return PathBuf::from(dir);
    }
    if let Some(xdg) = non_empty_trimmed(xdg_runtime) {
        return PathBuf::from(xdg).join("grein");
    }
    // Keep temp-dir runtime paths short so Unix domain sockets stay below macOS's 104-byte sun_path limit.
    let tag = non_empty_trimmed(uid_or_user)
        .map(|u| sanitize_slug(u, MAX_RUNTIME_TAG_LEN))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| match non_empty_trimmed(home) {
            Some(h) => fnv1a64_hex(h)[..8].to_string(),
            None => "user".to_string(),
        });
    std::env::temp_dir().join(format!("grein-{tag}"))
}

pub fn runtime_base_dir() -> PathBuf {
    let grein_runtime = std::env::var("GREIN_RUNTIME_DIR").ok();
    let xdg_runtime = std::env::var("XDG_RUNTIME_DIR").ok();
    #[cfg(unix)]
    let uid_or_user = Some(current_effective_uid().to_string());
    #[cfg(not(unix))]
    let uid_or_user = std::env::var("UID")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| std::env::var("USER").ok());
    let home = std::env::var("HOME").ok();
    resolve_runtime_base_from_env(
        grein_runtime.as_deref(),
        xdg_runtime.as_deref(),
        uid_or_user.as_deref(),
        home.as_deref(),
    )
}

#[cfg(unix)]
pub(crate) fn current_effective_uid() -> u32 {
    // SAFETY: `libc::geteuid()` is a thread-safe POSIX call returning the effective UID (`u32` on Unix targets).
    unsafe { libc::geteuid() }
}

fn final_segment_is_explicit(mut bytes: &[u8]) -> bool {
    while let Some(&last) = bytes.last() {
        if last == b'/' || last == b'\\' {
            bytes = &bytes[..bytes.len() - 1];
        } else {
            break;
        }
    }
    if bytes.is_empty() {
        return false;
    }
    let start = bytes
        .iter()
        .rposition(|&b| b == b'/' || b == b'\\')
        .map_or(0, |idx| idx + 1);
    let last_segment = &bytes[start..];
    last_segment != b"." && last_segment != b".."
}

pub(crate) fn has_explicit_final_dir_segment(dir: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        final_segment_is_explicit(dir.as_os_str().as_bytes())
    }
    #[cfg(not(unix))]
    {
        final_segment_is_explicit(dir.to_string_lossy().as_bytes())
    }
}

#[cfg(unix)]
fn trim_trailing_slashes_unix(dir: &Path) -> &Path {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    let mut bytes = dir.as_os_str().as_bytes();
    while bytes.len() > 1 && bytes.last() == Some(&b'/') {
        bytes = &bytes[..bytes.len() - 1];
    }
    Path::new(OsStr::from_bytes(bytes))
}

#[cfg(unix)]
fn open_dir_nofollow(dir: &Path) -> io::Result<std::os::unix::io::OwnedFd> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::io::{FromRawFd, OwnedFd};

    if !has_explicit_final_dir_segment(dir) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "runtime directory path must end with an explicit directory name: {}",
                dir.display()
            ),
        ));
    }

    let c_path = CString::new(dir.as_os_str().as_bytes()).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "runtime directory path contains interior nul byte",
        )
    })?;
    let flags = libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_DIRECTORY | libc::O_CLOEXEC;
    // SAFETY: `c_path` is a valid NUL-terminated string and `open` does not retain the pointer.
    let fd = unsafe { libc::open(c_path.as_ptr(), flags) };
    if fd >= 0 {
        // SAFETY: `fd` is a newly opened directory file descriptor owned exclusively here.
        return Ok(unsafe { OwnedFd::from_raw_fd(fd) });
    }
    let err = io::Error::last_os_error();
    match err.raw_os_error() {
        Some(libc::ELOOP) => Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("refusing symlink runtime directory: {}", dir.display()),
        )),
        Some(libc::ENOTDIR) => {
            if fs::symlink_metadata(dir).is_ok_and(|m| m.file_type().is_symlink()) {
                Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("refusing symlink runtime directory: {}", dir.display()),
                ))
            } else {
                Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!(
                        "runtime directory path exists and is not a directory: {}",
                        dir.display()
                    ),
                ))
            }
        }
        _ => Err(err),
    }
}

/// Ensures `dir` exists as a non-symlink directory owned by the current user with `0o700` permissions.
pub fn ensure_private_dir(dir: &Path) -> io::Result<()> {
    if dir.as_os_str().is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "runtime directory path is empty",
        ));
    }
    if !has_explicit_final_dir_segment(dir) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "runtime directory path must end with an explicit directory name: {}",
                dir.display()
            ),
        ));
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        use std::os::unix::io::AsRawFd;

        let target = trim_trailing_slashes_unix(dir);
        let fd = match open_dir_nofollow(target) {
            Ok(fd) => fd,
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                let mut builder = fs::DirBuilder::new();
                builder.recursive(true);
                builder.mode(0o700);
                match builder.create(target) {
                    Ok(()) => {}
                    Err(create_err) if create_err.kind() == io::ErrorKind::AlreadyExists => {}
                    Err(create_err) => return Err(create_err),
                }
                open_dir_nofollow(target)?
            }
            Err(err) => return Err(err),
        };

        let mut st = std::mem::MaybeUninit::<libc::stat>::uninit();
        // SAFETY: `fd` is a valid open directory descriptor and `st` points to writable stack memory.
        if unsafe { libc::fstat(fd.as_raw_fd(), st.as_mut_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `fstat` succeeded and initialized `st`.
        let st = unsafe { st.assume_init() };
        if (st.st_mode & libc::S_IFMT) != libc::S_IFDIR {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!(
                    "runtime directory path exists and is not a directory: {}",
                    dir.display()
                ),
            ));
        }
        let expected_uid = current_effective_uid();
        if st.st_uid != expected_uid {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "runtime directory {} is owned by uid {}, expected {}",
                    dir.display(),
                    st.st_uid,
                    expected_uid
                ),
            ));
        }
        if (st.st_mode & 0o777) != 0o700 {
            // SAFETY: `fd` is a verified user-owned non-symlink directory descriptor.
            if unsafe { libc::fchmod(fd.as_raw_fd(), 0o700) } != 0 {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(())
    }

    #[cfg(not(unix))]
    {
        match fs::symlink_metadata(dir) {
            Ok(_) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                let mut builder = fs::DirBuilder::new();
                builder.recursive(true);
                match builder.create(dir) {
                    Ok(()) => {}
                    Err(create_err) if create_err.kind() == io::ErrorKind::AlreadyExists => {}
                    Err(create_err) => return Err(create_err),
                }
            }
            Err(err) => return Err(err),
        }

        let meta = fs::symlink_metadata(dir)?;
        if meta.file_type().is_symlink() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("refusing symlink runtime directory: {}", dir.display()),
            ));
        }
        if !meta.file_type().is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!(
                    "runtime directory path exists and is not a directory: {}",
                    dir.display()
                ),
            ));
        }
        Ok(())
    }
}

pub fn resolve_data_base_from_env(
    grein_data: Option<&str>,
    xdg_data: Option<&str>,
    home: Option<&str>,
) -> PathBuf {
    resolve_xdg_base(
        grein_data,
        xdg_data,
        home,
        &[".local", "share"],
        "grein-data",
    )
}

pub fn data_base_dir() -> PathBuf {
    xdg_base_from_env(
        "GREIN_DATA_DIR",
        "XDG_DATA_HOME",
        "HOME",
        &[".local", "share"],
        "grein-data",
    )
}

pub fn resolve_config_base_from_env(
    grein_config: Option<&str>,
    xdg_config: Option<&str>,
    home: Option<&str>,
) -> Option<PathBuf> {
    if let Some(dir) = non_empty_trimmed(grein_config) {
        return Some(PathBuf::from(dir));
    }
    if let Some(xdg) = non_empty_trimmed(xdg_config) {
        return Some(PathBuf::from(xdg).join("grein"));
    }
    if let Some(home) = non_empty_trimmed(home) {
        return Some(PathBuf::from(home).join(".config").join("grein"));
    }
    None
}

pub fn config_base_dir() -> Option<PathBuf> {
    let grein_config = std::env::var("GREIN_CONFIG_DIR").ok();
    let xdg_config = std::env::var("XDG_CONFIG_HOME").ok();
    let home = std::env::var("HOME").ok();
    resolve_config_base_from_env(
        grein_config.as_deref(),
        xdg_config.as_deref(),
        home.as_deref(),
    )
}

pub fn resolve_cache_base_from_env(
    grein_cache: Option<&str>,
    xdg_cache: Option<&str>,
    home: Option<&str>,
) -> PathBuf {
    resolve_xdg_base(grein_cache, xdg_cache, home, &[".cache"], "grein-cache")
}

pub fn cache_base_dir() -> PathBuf {
    xdg_base_from_env(
        "GREIN_CACHE_DIR",
        "XDG_CACHE_HOME",
        "HOME",
        &[".cache"],
        "grein-cache",
    )
}

pub fn workspace_state_dir_with_base(state_base: &Path, anchor: &Path) -> PathBuf {
    state_base
        .join("workspaces")
        .join(WorkspaceKey::from_anchor(anchor).dir_name())
}

pub fn workspace_state_dir(anchor: &Path) -> PathBuf {
    workspace_state_dir_with_base(&state_base_dir(), anchor)
}

pub fn workspace_db_path_with_base(state_base: &Path, anchor: &Path) -> PathBuf {
    workspace_state_dir_with_base(state_base, anchor).join("session.db")
}

pub fn workspace_db_path(anchor: &Path) -> PathBuf {
    workspace_state_dir(anchor).join("session.db")
}

pub fn workspace_socket_path_with_base(runtime_base: &Path, anchor: &Path) -> PathBuf {
    runtime_base.join(format!("{}.sock", WorkspaceKey::from_anchor(anchor).hash))
}

pub fn workspace_socket_path(anchor: &Path) -> PathBuf {
    workspace_socket_path_with_base(&runtime_base_dir(), anchor)
}

pub fn global_state_dir() -> PathBuf {
    state_base_dir()
}

pub fn global_session_db_path_with_base(state_base: &Path) -> PathBuf {
    state_base.join("session.db")
}

pub fn global_session_db_path() -> PathBuf {
    global_session_db_path_with_base(&global_state_dir())
}

pub fn global_daemon_socket_path_with_base(runtime_base: &Path) -> PathBuf {
    runtime_base.join("daemon.sock")
}

pub fn global_daemon_socket_path() -> PathBuf {
    global_daemon_socket_path_with_base(&runtime_base_dir())
}

pub fn global_daemon_log_path_with_base(state_base: &Path) -> PathBuf {
    state_base.join("daemon.log")
}

pub fn global_daemon_log_path() -> PathBuf {
    global_daemon_log_path_with_base(&global_state_dir())
}

pub fn legacy_workspaces_dir_with_base(state_base: &Path) -> PathBuf {
    state_base.join("workspaces")
}

pub fn legacy_workspaces_dir() -> PathBuf {
    legacy_workspaces_dir_with_base(&state_base_dir())
}

pub fn worktrees_base_dir() -> PathBuf {
    let grein_worktree = std::env::var("GREIN_WORKTREE_DIR").ok();
    let grein_data = std::env::var("GREIN_DATA_DIR").ok();
    let xdg_data = std::env::var("XDG_DATA_HOME").ok();
    let home = std::env::var("HOME").ok();
    resolve_worktrees_base_from_env(
        grein_worktree.as_deref(),
        grein_data.as_deref(),
        xdg_data.as_deref(),
        home.as_deref(),
    )
}

pub fn worktrees_dir_for_repo_with_base(
    worktrees_base: &Path,
    primary_repo_root: &Path,
) -> PathBuf {
    worktrees_base.join(WorkspaceKey::from_anchor(primary_repo_root).dir_name())
}

pub fn worktrees_dir_for_repo(primary_repo_root: &Path) -> PathBuf {
    worktrees_dir_for_repo_with_base(&worktrees_base_dir(), primary_repo_root)
}

pub fn shadow_base_dir() -> PathBuf {
    cache_base_dir().join("shadow")
}

pub fn shadow_dir_for_workspace_with_base(shadow_base: &Path, workspace_root: &Path) -> PathBuf {
    shadow_base.join(WorkspaceKey::from_anchor(workspace_root).dir_name())
}

pub fn shadow_dir_for_workspace(workspace_root: &Path) -> PathBuf {
    shadow_dir_for_workspace_with_base(&shadow_base_dir(), workspace_root)
}

pub fn snapshots_base_dir() -> PathBuf {
    cache_base_dir().join("snapshots")
}

pub fn snapshots_dir_for_workspace_with_base(base: &Path, primary_root: &Path) -> PathBuf {
    base.join(WorkspaceKey::from_anchor(primary_root).dir_name())
}

pub fn snapshots_dir_for_workspace(primary_root: &Path) -> PathBuf {
    snapshots_dir_for_workspace_with_base(&snapshots_base_dir(), primary_root)
}

fn is_sep(b: u8) -> bool {
    b == b'/' || b == b'\\'
}

fn strip_path_prefix<'a>(path: &'a str, base: &str) -> Option<&'a str> {
    let base = base.trim_end_matches(['/', '\\']);
    if base.is_empty() || path.len() <= base.len() {
        return None;
    }
    let p_bytes = path.as_bytes();
    let b_bytes = base.as_bytes();
    for (&pb, &bb) in p_bytes.iter().zip(b_bytes.iter()) {
        if pb != bb && !(is_sep(pb) && is_sep(bb)) {
            return None;
        }
    }
    if is_sep(p_bytes[b_bytes.len()]) {
        Some(path[b_bytes.len()..].trim_start_matches(['/', '\\']))
    } else {
        None
    }
}

fn find_grein_worktrees_tail(path: &str) -> Option<&str> {
    const GREIN: &[u8] = b"grein";
    const WORKTREES: &[u8] = b"worktrees";
    let marker_len = GREIN.len() + 1 + WORKTREES.len() + 1;
    let bytes = path.as_bytes();
    if bytes.len() < marker_len {
        return None;
    }
    for i in 0..=bytes.len() - marker_len {
        if i > 0 && !is_sep(bytes[i - 1]) {
            continue;
        }
        let slice = &bytes[i..];
        if slice.starts_with(GREIN)
            && is_sep(slice[GREIN.len()])
            && slice[GREIN.len() + 1..].starts_with(WORKTREES)
            && is_sep(slice[marker_len - 1])
        {
            return Some(path[i + marker_len..].trim_start_matches(['/', '\\']));
        }
    }
    None
}

fn split_repo_slug_and_subpath(tail: &str) -> Option<(String, &str)> {
    let trimmed = tail.trim_start_matches(['/', '\\']);
    let sep1 = trimmed.find(['/', '\\'])?;
    let repo_key = &trimmed[..sep1];
    if repo_key.is_empty() {
        return None;
    }
    let after_repo = trimmed[sep1 + 1..].trim_start_matches(['/', '\\']);
    if after_repo.is_empty() {
        return None;
    }
    let (slug, sub) = match after_repo.find(['/', '\\']) {
        Some(sep2) => (
            &after_repo[..sep2],
            after_repo[sep2 + 1..].trim_matches(['/', '\\']),
        ),
        None => (after_repo, ""),
    };
    if slug.is_empty() {
        None
    } else {
        Some((slug.to_string(), sub))
    }
}

pub fn extract_worktree_slug_and_subpath_with_base<'a>(
    path_str: &'a str,
    worktrees_base: Option<&Path>,
) -> Option<(String, &'a str)> {
    let trimmed = path_str.trim();
    if let Some(base_str) = worktrees_base.and_then(|p| p.to_str()) {
        if let Some(tail) = strip_path_prefix(trimmed, base_str) {
            if let Some(res) = split_repo_slug_and_subpath(tail) {
                return Some(res);
            }
        }
    }
    find_grein_worktrees_tail(trimmed).and_then(split_repo_slug_and_subpath)
}

pub fn extract_worktree_slug_and_subpath(path_str: &str) -> Option<(String, &str)> {
    let base = worktrees_base_dir();
    extract_worktree_slug_and_subpath_with_base(path_str, Some(&base))
}

#[path = "tests_paths.rs"]
#[cfg(test)]
mod tests_paths;
