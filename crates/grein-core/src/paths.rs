use std::fs;
use std::io;
use std::path::{Path, PathBuf};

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
fn current_effective_uid() -> u32 {
    extern "C" {
        fn geteuid() -> u32;
    }
    // SAFETY: `geteuid()` is a thread-safe POSIX call returning the effective UID (`u32` on Unix targets).
    unsafe { geteuid() }
}

/// Ensures `dir` exists as a non-symlink directory owned by the current user with `0o700` permissions.
pub fn ensure_private_dir(dir: &Path) -> io::Result<()> {
    if dir.as_os_str().is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "runtime directory path is empty",
        ));
    }

    match fs::symlink_metadata(dir) {
        Ok(_) => {}
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            let mut builder = fs::DirBuilder::new();
            builder.recursive(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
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

    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let expected_uid = current_effective_uid();
        if meta.uid() != expected_uid {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "runtime directory {} is owned by uid {}, expected {}",
                    dir.display(),
                    meta.uid(),
                    expected_uid
                ),
            ));
        }
        if (meta.permissions().mode() & 0o777) != 0o700 {
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
        }
    }

    Ok(())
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
    data_base_dir().join("worktrees")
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "grein-paths-test-{label}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn fnv1a64_matches_standard_test_vectors() {
        assert_eq!(fnv1a64_hex(""), "cbf29ce484222325");
        assert_eq!(fnv1a64_hex("a"), "af63dc4c8601ec8c");
        assert_eq!(fnv1a64_hex("foobar"), "85944171f73967e8");
    }

    #[test]
    fn workspace_key_sanitizes_slug_and_hashes_canonical_path() {
        let root = unique_temp_dir("ws-key");
        let repo = root.join("My App (v2)!!___very-long-repository-name-exceeding-limit");
        fs::create_dir_all(&repo).expect("create repo dir");

        let key = WorkspaceKey::from_anchor(&repo);
        assert!(key.slug.len() <= 32);
        assert_eq!(key.slug, "my-app-v2-___very-long-repositor");
        assert!(!key.slug.starts_with('-'));
        assert!(!key.slug.ends_with('-'));
        assert!(!key.slug.ends_with('.'));
        assert_eq!(key.hash.len(), 16);
        assert!(key
            .hash
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
        assert_eq!(key.dir_name(), format!("{}-{}", key.slug, key.hash));

        let dot_path = repo.join(".");
        let key_from_dot = WorkspaceKey::from_anchor(&dot_path);
        assert_eq!(key_from_dot, key);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn workspace_key_falls_back_to_workspace_when_slug_empty() {
        let key = WorkspaceKey::from_anchor(Path::new("/"));
        assert_eq!(key.slug, "workspace");
        assert_eq!(key.hash, fnv1a64_hex("/"));

        let punct = WorkspaceKey::from_anchor(Path::new("/nonexistent-dir-check/...---..."));
        assert_eq!(punct.slug, "workspace");

        let unicode = WorkspaceKey::from_anchor(Path::new("/nonexistent-dir-check/café repo"));
        assert_eq!(unicode.slug, "caf-repo");
    }

    #[test]
    fn resolves_state_data_and_cache_precedence_and_filters_blank_values() {
        let state_override = resolve_state_base_from_env(
            Some(" /custom/state "),
            Some("/xdg/state"),
            Some("/home/user"),
        );
        assert_eq!(state_override, PathBuf::from("/custom/state"));

        let state_xdg =
            resolve_state_base_from_env(Some("   "), Some("/xdg/state"), Some("/home/user"));
        assert_eq!(state_xdg, PathBuf::from("/xdg/state/grein"));

        let state_home = resolve_state_base_from_env(None, Some(""), Some("/home/user"));
        assert_eq!(state_home, PathBuf::from("/home/user/.local/state/grein"));

        let state_tmp = resolve_state_base_from_env(None, None, Some("  "));
        assert_eq!(state_tmp, std::env::temp_dir().join("grein-state"));

        assert_eq!(
            resolve_data_base_from_env(Some("/custom/data"), Some("/xdg/data"), Some("/home/u")),
            PathBuf::from("/custom/data")
        );
        assert_eq!(
            resolve_data_base_from_env(None, Some("/xdg/data"), Some("/home/u")),
            PathBuf::from("/xdg/data/grein")
        );
        assert_eq!(
            resolve_data_base_from_env(None, None, Some("/home/u")),
            PathBuf::from("/home/u/.local/share/grein")
        );
        assert_eq!(
            resolve_data_base_from_env(None, None, None),
            std::env::temp_dir().join("grein-data")
        );

        assert_eq!(
            resolve_cache_base_from_env(Some("/custom/cache"), Some("/xdg/cache"), Some("/home/u")),
            PathBuf::from("/custom/cache")
        );
        assert_eq!(
            resolve_cache_base_from_env(None, Some("/xdg/cache"), Some("/home/u")),
            PathBuf::from("/xdg/cache/grein")
        );
        assert_eq!(
            resolve_cache_base_from_env(None, None, Some("/home/u")),
            PathBuf::from("/home/u/.cache/grein")
        );
        assert_eq!(
            resolve_cache_base_from_env(None, None, None),
            std::env::temp_dir().join("grein-cache")
        );
    }

    #[test]
    fn resolves_runtime_base_precedence_and_short_temp_tags() {
        assert_eq!(
            resolve_runtime_base_from_env(
                Some("/custom/run"),
                Some("/run/user/1000"),
                Some("1000"),
                Some("/home/u"),
            ),
            PathBuf::from("/custom/run")
        );
        assert_eq!(
            resolve_runtime_base_from_env(
                None,
                Some("/run/user/1000"),
                Some("1000"),
                Some("/home/u"),
            ),
            PathBuf::from("/run/user/1000/grein")
        );
        assert_eq!(
            resolve_runtime_base_from_env(
                None,
                Some(" "),
                Some("Alice_VeryLongUserName"),
                Some("/home/u"),
            ),
            std::env::temp_dir().join("grein-alice_verylo")
        );

        let home_hashed = resolve_runtime_base_from_env(None, None, None, Some("/home/alice"));
        let expected_hash = &fnv1a64_hex("/home/alice")[..8];
        assert_eq!(
            home_hashed,
            std::env::temp_dir().join(format!("grein-{expected_hash}"))
        );

        assert_eq!(
            resolve_runtime_base_from_env(None, None, Some("---"), None),
            std::env::temp_dir().join("grein-user")
        );
    }

    #[test]
    fn builds_workspace_state_db_socket_worktree_and_shadow_paths() {
        let anchor = Path::new("/nonexistent/repo-alpha");
        let key = WorkspaceKey::from_anchor(anchor);

        let state_base = Path::new("/tmp/grein-state-root");
        let runtime_base = Path::new("/tmp/grein-run");
        let worktrees_base = Path::new("/tmp/grein-data/worktrees");
        let shadow_base = Path::new("/tmp/grein-cache/shadow");

        assert_eq!(
            workspace_state_dir_with_base(state_base, anchor),
            state_base.join("workspaces").join(key.dir_name())
        );
        assert_eq!(
            workspace_db_path_with_base(state_base, anchor),
            state_base
                .join("workspaces")
                .join(key.dir_name())
                .join("session.db")
        );
        let sock = workspace_socket_path_with_base(runtime_base, anchor);
        assert_eq!(sock, runtime_base.join(format!("{}.sock", key.hash)));
        assert!(sock.to_string_lossy().len() < 104);

        assert_eq!(
            worktrees_dir_for_repo_with_base(worktrees_base, anchor),
            worktrees_base.join(key.dir_name())
        );
        assert_eq!(
            shadow_dir_for_workspace_with_base(shadow_base, anchor),
            shadow_base.join(key.dir_name())
        );
    }

    #[test]
    fn extracts_worktree_slug_and_subpath_for_unix_windows_and_custom_base() {
        assert_eq!(
            extract_worktree_slug_and_subpath_with_base(
                "/home/u/.local/share/grein/worktrees/myrepo-0123456789abcdef/feat-x",
                None,
            ),
            Some(("feat-x".to_string(), ""))
        );
        assert_eq!(
            extract_worktree_slug_and_subpath_with_base(
                "/home/u/.local/share/grein/worktrees/myrepo-0123456789abcdef/feat-x/crates/grein-tui/",
                None,
            ),
            Some(("feat-x".to_string(), "crates/grein-tui"))
        );
        assert_eq!(
            extract_worktree_slug_and_subpath_with_base(
                r"C:\Users\u\AppData\Local\grein\worktrees\myrepo-0123456789abcdef\feat-win\src\lib.rs",
                None,
            ),
            Some(("feat-win".to_string(), r"src\lib.rs"))
        );
        assert_eq!(
            extract_worktree_slug_and_subpath_with_base(
                "grein/worktrees/myrepo-0123456789abcdef/feat-rel/src",
                None,
            ),
            Some(("feat-rel".to_string(), "src"))
        );
        assert_eq!(
            extract_worktree_slug_and_subpath_with_base(
                "/custom/data/worktrees/myrepo-0123456789abcdef/feat-custom/crates/grein-core",
                Some(Path::new("/custom/data/worktrees")),
            ),
            Some(("feat-custom".to_string(), "crates/grein-core"))
        );
        assert_eq!(
            extract_worktree_slug_and_subpath_with_base(
                "/custom/data/worktrees/myrepo-0123456789abcdef",
                Some(Path::new("/custom/data/worktrees")),
            ),
            None
        );
        assert_eq!(
            extract_worktree_slug_and_subpath_with_base(
                "/custom/data/worktrees-other/myrepo-0123456789abcdef/feat-x",
                Some(Path::new("/custom/data/worktrees")),
            ),
            None
        );
        assert_eq!(
            extract_worktree_slug_and_subpath_with_base("/home/u/projects/grein", None),
            None
        );
    }

    #[test]
    fn builds_global_state_db_log_socket_and_legacy_workspaces_paths() {
        let state_base = resolve_state_base_from_env(
            Some("/custom/state"),
            Some("/xdg/state"),
            Some("/home/alice"),
        );
        assert_eq!(state_base, PathBuf::from("/custom/state"));
        assert_eq!(
            global_session_db_path_with_base(&state_base),
            PathBuf::from("/custom/state/session.db")
        );
        assert_eq!(
            global_daemon_log_path_with_base(&state_base),
            PathBuf::from("/custom/state/daemon.log")
        );
        assert_eq!(
            legacy_workspaces_dir_with_base(&state_base),
            PathBuf::from("/custom/state/workspaces")
        );

        let xdg_state = resolve_state_base_from_env(None, Some("/xdg/state"), Some("/home/alice"));
        assert_eq!(
            global_session_db_path_with_base(&xdg_state),
            PathBuf::from("/xdg/state/grein/session.db")
        );

        let home_state = resolve_state_base_from_env(None, None, Some("/home/alice"));
        assert_eq!(
            global_session_db_path_with_base(&home_state),
            PathBuf::from("/home/alice/.local/state/grein/session.db")
        );

        let runtime_override = resolve_runtime_base_from_env(
            Some("/custom/run"),
            Some("/xdg/run"),
            Some("1000"),
            Some("/home/alice"),
        );
        assert_eq!(
            global_daemon_socket_path_with_base(&runtime_override),
            PathBuf::from("/custom/run/daemon.sock")
        );

        let runtime_xdg = resolve_runtime_base_from_env(
            None,
            Some("/run/user/1000"),
            Some("1000"),
            Some("/home/alice"),
        );
        assert_eq!(
            global_daemon_socket_path_with_base(&runtime_xdg),
            PathBuf::from("/run/user/1000/grein/daemon.sock")
        );

        let runtime_fallback = resolve_runtime_base_from_env(
            None,
            None,
            Some("Alice_VeryLongUserName"),
            Some("/home/alice"),
        );
        let fallback_sock = global_daemon_socket_path_with_base(&runtime_fallback);
        assert_eq!(
            fallback_sock,
            std::env::temp_dir()
                .join("grein-alice_verylo")
                .join("daemon.sock")
        );
        assert!(
            fallback_sock.to_string_lossy().len() < 104,
            "socket path {} must stay < 104 bytes",
            fallback_sock.display()
        );

        assert_eq!(
            global_session_db_path(),
            global_state_dir().join("session.db")
        );
        assert_eq!(
            global_daemon_log_path(),
            global_state_dir().join("daemon.log")
        );
        assert_eq!(
            legacy_workspaces_dir(),
            state_base_dir().join("workspaces")
        );
        assert_eq!(
            global_daemon_socket_path(),
            runtime_base_dir().join("daemon.sock")
        );
    }

    #[cfg(unix)]
    #[test]
    fn ensure_private_dir_enforces_0700_and_rejects_symlinks_and_files() {
        use std::os::unix::fs::PermissionsExt;

        let root = unique_temp_dir("private-dir");
        let nested = root.join("nested").join("run");
        ensure_private_dir(&nested).expect("create private dir");

        let meta = fs::symlink_metadata(&nested).expect("metadata");
        assert!(meta.file_type().is_dir());
        assert_eq!(meta.permissions().mode() & 0o777, 0o700);

        fs::set_permissions(&nested, fs::Permissions::from_mode(0o755)).expect("loosen mode");
        ensure_private_dir(&nested).expect("tighten existing dir");
        let tightened = fs::symlink_metadata(&nested).expect("tightened metadata");
        assert_eq!(tightened.permissions().mode() & 0o777, 0o700);

        let target = root.join("target-dir");
        fs::create_dir_all(&target).expect("target dir");
        fs::set_permissions(&target, fs::Permissions::from_mode(0o755)).expect("target mode");
        let sym = root.join("sym-run");
        std::os::unix::fs::symlink(&target, &sym).expect("symlink");
        let sym_err = ensure_private_dir(&sym).expect_err("must reject symlink");
        assert_eq!(sym_err.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(
            fs::symlink_metadata(&target)
                .expect("target intact")
                .permissions()
                .mode()
                & 0o777,
            0o755
        );

        let file_path = root.join("not-a-dir");
        fs::write(&file_path, b"x").expect("write file");
        assert!(ensure_private_dir(&file_path).is_err());
        assert!(ensure_private_dir(Path::new("")).is_err());

        let _ = fs::remove_dir_all(&root);
    }
}
