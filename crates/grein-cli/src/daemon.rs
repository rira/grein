use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;
use tokio::sync::Semaphore;

use crate::engine::{dispatch_json_rpc, GreinEngine, InProcessEngine};

pub(crate) const MAX_NDJSON_FRAME_BYTES: usize = 16 * 1024 * 1024;
const NDJSON_BURST_INITIAL_CAP: usize = 16 * 1024;
const NDJSON_BURST_MAX_RETAINED_CAP: usize = 256 * 1024;
const NDJSON_BURST_MAX_EVENTS: usize = 64;
const MAX_CONCURRENT_CONNECTIONS: usize = 256;
const SUBSCRIBER_WRITE_TIMEOUT: Duration = Duration::from_secs(5);
pub(crate) const SPAWN_LOCK_PPID_ENV: &str = "GREIN_DAEMON_LOCK_PPID";

static CAPTURED_SPAWN_LOCK_PPID: OnceLock<Option<u32>> = OnceLock::new();
static SPAWN_LOCK_PPID_CONSUMED: AtomicBool = AtomicBool::new(false);

/// Captures `GREIN_DAEMON_LOCK_PPID` before the multi-threaded Tokio runtime starts so daemon
/// startup never mutates process `environ` concurrently across threads.
pub fn capture_spawn_lock_ppid_before_runtime() {
    let _ = CAPTURED_SPAWN_LOCK_PPID.get_or_init(|| {
        std::env::var(SPAWN_LOCK_PPID_ENV)
            .ok()
            .and_then(|s| s.trim().parse::<u32>().ok())
    });
}

pub(crate) async fn read_bounded_line<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
    out: &mut String,
    max_bytes: usize,
) -> std::io::Result<usize> {
    out.clear();
    let mut raw = Vec::new();
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            break;
        }
        if let Some(nl_pos) = available.iter().position(|&b| b == b'\n') {
            let take_len = nl_pos + 1;
            if raw.len() + take_len > max_bytes {
                reader.consume(take_len);
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("NDJSON frame exceeds maximum size of {max_bytes} bytes"),
                ));
            }
            raw.extend_from_slice(&available[..take_len]);
            reader.consume(take_len);
            break;
        }
        if raw.len() + available.len() > max_bytes {
            let avail_len = available.len();
            reader.consume(avail_len);
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("NDJSON frame exceeds maximum size of {max_bytes} bytes"),
            ));
        }
        raw.extend_from_slice(available);
        let avail_len = available.len();
        reader.consume(avail_len);
    }
    if raw.is_empty() {
        return Ok(0);
    }
    let s = String::from_utf8(raw).map_err(|e| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("invalid UTF-8 in NDJSON frame: {e}"),
        )
    })?;
    let len = s.len();
    *out = s;
    Ok(len)
}

#[cfg(unix)]
pub(crate) fn current_euid() -> u32 {
    crate::daemon_ctl::current_euid()
}

#[cfg(unix)]
fn is_shared_sticky_temp_dir(path: &Path, meta: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let owner = meta.uid();
    let trusted_shared_owner = owner == 0 || owner == 65534 || owner == current_euid();
    trusted_shared_owner
        && (meta.permissions().mode() & 0o1000) != 0
        && (path == Path::new("/tmp")
            || path == Path::new("/var/tmp")
            || path == Path::new("/private/tmp")
            || path == std::env::temp_dir())
}

/// Ensures `socket_path`'s parent directory exists with private `0o700` permissions and
/// verified UID ownership, refusing symlinked directories (except shared sticky system temp roots).
pub(crate) fn ensure_secure_socket_parent(socket_path: &Path) -> std::io::Result<()> {
    let Some(parent) = socket_path.parent() else {
        return Ok(());
    };
    if parent.as_os_str().is_empty() {
        return Ok(());
    }

    #[cfg(unix)]
    if let Ok(meta) = std::fs::symlink_metadata(parent) {
        if meta.file_type().is_symlink() {
            if let Ok(target_meta) = std::fs::metadata(parent) {
                if target_meta.is_dir() && is_shared_sticky_temp_dir(parent, &target_meta) {
                    return Ok(());
                }
            }
        } else if meta.is_dir() && is_shared_sticky_temp_dir(parent, &meta) {
            return Ok(());
        }
    }

    grein_core::paths::ensure_private_dir(parent)
}

fn write_pid_file(pid_path: &Path, pid: u32) -> std::io::Result<()> {
    #[cfg(unix)]
    match std::fs::symlink_metadata(pid_path) {
        Ok(meta) => {
            use std::os::unix::fs::MetadataExt;
            if meta.file_type().is_symlink() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    format!("refusing symlink pid path {}", pid_path.display()),
                ));
            }
            if !meta.is_file() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    format!("pid path {} is not a regular file", pid_path.display()),
                ));
            }
            let expected_uid = current_euid();
            if meta.uid() != expected_uid {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    format!(
                        "pid file {} is owned by uid {}, expected {}",
                        pid_path.display(),
                        meta.uid(),
                        expected_uid
                    ),
                ));
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(err),
    }
    let parent = pid_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut tmp = tempfile::Builder::new()
        .prefix(".pid.")
        .rand_bytes(6)
        .tempfile_in(parent)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tmp.as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    writeln!(tmp.as_file_mut(), "{pid}")?;
    tmp.persist(pid_path).map_err(|err| err.error)?;
    Ok(())
}

fn read_shadow_primary_root(shadow_base: &Path) -> Option<PathBuf> {
    let meta_path = shadow_base.join(grein_workspace::shadow::SHADOW_META_FILE);
    let bytes = std::fs::read(meta_path).ok()?;
    let meta: Value = serde_json::from_slice(&bytes).ok()?;
    let raw = meta.get("primary_root")?.as_str()?;
    if raw.is_empty() {
        return None;
    }
    let path = PathBuf::from(raw);
    Some(path.canonicalize().unwrap_or(path))
}

/// Resolves the canonical workspace anchor: primary git repo root (including from linked
/// worktrees and nested subdirectories), or primary root of a shadow workspace, falling
/// back to canonicalized `cwd`.
pub fn resolve_workspace_anchor(cwd: &Path) -> PathBuf {
    let canonical = cwd.canonicalize().unwrap_or_else(|_| cwd.to_path_buf());
    for ancestor in canonical.ancestors() {
        if let Some(primary_root) = read_shadow_primary_root(ancestor) {
            return primary_root;
        }
    }
    if let Some(root) = grein_workspace::worktrees::resolve_primary_repo_root(cwd) {
        return root;
    }
    canonical
}

pub fn resolve_state_dir(cwd: &Path) -> PathBuf {
    grein_core::paths::workspace_state_dir(&resolve_workspace_anchor(cwd))
}

pub fn resolve_db_path(cwd: &Path) -> PathBuf {
    grein_core::paths::workspace_db_path(&resolve_workspace_anchor(cwd))
}

pub fn resolve_socket_path(cwd: &Path) -> PathBuf {
    grein_core::paths::workspace_socket_path(&resolve_workspace_anchor(cwd))
}

pub fn default_state_dir() -> PathBuf {
    grein_core::paths::global_state_dir()
}

pub fn default_db_path() -> PathBuf {
    grein_core::paths::global_session_db_path()
}

pub fn default_socket_path() -> PathBuf {
    grein_core::paths::global_daemon_socket_path()
}

pub fn default_daemon_log_path() -> PathBuf {
    grein_core::paths::global_daemon_log_path()
}

pub async fn run_daemon_with_socket(
    socket_path: PathBuf,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let db_path = socket_path
        .parent()
        .map(|p| p.join("session.db"))
        .unwrap_or_else(|| PathBuf::from("session.db"));
    run_daemon_with_socket_and_db(socket_path, db_path).await
}

async fn handle_legacy(engine: &dyn GreinEngine, line: &str) -> String {
    if line == "ping" {
        return "pong\n".to_string();
    }
    if let Some(prompt) = line.strip_prefix("send_turn:") {
        return match engine.send_turn(prompt).await {
            Ok(result) => format!("ok:{}\n", result.node_id),
            Err(e) => format!("error:{e}\n"),
        };
    }
    if line == "list_entries" {
        return match engine.snapshot().await {
            Ok(snapshot) => format!("entries:{}\n", snapshot.node_count),
            Err(e) => format!("error:{e}\n"),
        };
    }
    "ok\n".to_string()
}

fn parse_subscribe_events_id(line: &str) -> Option<Value> {
    let req: Value = serde_json::from_str(line).ok()?;
    let method = req.get("method").and_then(Value::as_str)?;
    if method == "session.subscribe_events" {
        Some(req.get("id").cloned().unwrap_or(Value::Null))
    } else {
        None
    }
}

pub async fn run_daemon_with_socket_and_db(
    socket_path: PathBuf,
    db_path: PathBuf,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let engine = tokio::task::spawn_blocking(move || {
        if let Some(parent) = db_path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| crate::engine::EngineError::Storage(e.to_string()))?;
            }
        }
        let storage = grein_core::storage::sqlite::SqliteStorage::open(&db_path)
            .map_err(|e| crate::engine::EngineError::Storage(e.to_string()))?;
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let acp_config = crate::engine::AcpBackendConfig::discover_default(cwd.clone());
        let mut deps =
            crate::engine::EngineDependencies::for_storage(Arc::new(storage), cwd, acp_config);
        deps.workspace_routing_factory = Some(crate::bootstrap::workspace_routing_factory());
        let engine = InProcessEngine::with_dependencies(deps)?;
        if let Some(parent) = db_path.parent().filter(|p| !p.as_os_str().is_empty()) {
            engine.set_state_dir(parent.to_path_buf());
        }
        Ok::<_, crate::engine::EngineError>(Arc::new(engine.with_command_discovery(Arc::new(
            crate::skills_discovery::FsAgentCommandDiscoveryProvider::new(),
        ))))
    })
    .await
    .map_err(|e| std::io::Error::other(format!("open engine task failed: {e}")))??;
    let dyn_engine: Arc<dyn GreinEngine> = Arc::clone(&engine) as Arc<dyn GreinEngine>;
    let res = run_daemon_with_engine(socket_path, dyn_engine).await;
    engine.shutdown().await;
    res
}

pub(crate) fn prepare_daemon_socket(socket_path: &Path) -> std::io::Result<()> {
    ensure_secure_socket_parent(socket_path)?;
    match std::fs::symlink_metadata(socket_path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    format!("refusing symlink socket path {}", socket_path.display()),
                ));
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                let expected_uid = current_euid();
                if meta.uid() != expected_uid {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::PermissionDenied,
                        format!(
                            "socket path {} is owned by uid {}, expected {}",
                            socket_path.display(),
                            meta.uid(),
                            expected_uid
                        ),
                    ));
                }
            }
            match std::os::unix::net::UnixStream::connect(socket_path) {
                Ok(_) => {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::AddrInUse,
                        format!("daemon is already running at {}", socket_path.display()),
                    ));
                }
                Err(err)
                    if matches!(
                        err.kind(),
                        std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::NotFound
                    ) =>
                {
                    let _ = std::fs::remove_file(socket_path);
                }
                Err(err) => {
                    return Err(err);
                }
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(err),
    }
    Ok(())
}

pub fn pid_path_for_socket(socket_path: &Path) -> PathBuf {
    if socket_path.extension().and_then(|e| e.to_str()) == Some("sock") {
        socket_path.with_extension("pid")
    } else {
        PathBuf::from(format!("{}.pid", socket_path.display()))
    }
}

pub(crate) async fn daemon_shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut sigterm = signal(SignalKind::terminate()).ok();
        match sigterm.as_mut() {
            Some(term) => {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = term.recv() => {}
                }
            }
            None => {
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

pub async fn run_daemon_with_engine(
    socket_path: PathBuf,
    engine: Arc<dyn GreinEngine>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    run_daemon_with_engine_until(socket_path, engine, daemon_shutdown_signal(), || async {}).await
}

fn is_spawned_under_parent_lock() -> bool {
    if SPAWN_LOCK_PPID_CONSUMED.swap(true, Ordering::AcqRel) {
        return false;
    }
    #[cfg(unix)]
    {
        let expected = CAPTURED_SPAWN_LOCK_PPID
            .get()
            .copied()
            .flatten()
            .or_else(|| {
                std::env::var(SPAWN_LOCK_PPID_ENV)
                    .ok()
                    .and_then(|s| s.trim().parse::<u32>().ok())
            });
        if let Some(expected_ppid) = expected {
            return expected_ppid == std::os::unix::process::parent_id();
        }
    }
    false
}

async fn write_frame_with_timeout<W: AsyncWriteExt + Unpin>(
    writer: &mut W,
    bytes: &[u8],
) -> std::io::Result<()> {
    tokio::time::timeout(SUBSCRIBER_WRITE_TIMEOUT, async {
        writer.write_all(bytes).await?;
        writer.flush().await
    })
    .await
    .map_err(|_| {
        std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "timed out writing daemon socket response",
        )
    })?
}

#[cfg(unix)]
fn bind_socket_with_private_permissions(
    socket_path: &Path,
) -> std::io::Result<std::os::unix::net::UnixListener> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let parent = socket_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let parent_meta = std::fs::symlink_metadata(parent).map_err(|err| {
        std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!(
                "refusing to bind socket {} without verifying parent directory {}: {err}",
                socket_path.display(),
                parent.display()
            ),
        )
    })?;
    let effective_parent_meta = if parent_meta.file_type().is_symlink() {
        let target_meta = std::fs::metadata(parent).map_err(|err| {
            std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!(
                    "refusing symlinked parent directory {} for socket {}: {err}",
                    parent.display(),
                    socket_path.display()
                ),
            )
        })?;
        if !target_meta.is_dir() || !is_shared_sticky_temp_dir(parent, &target_meta) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!(
                    "refusing symlinked parent directory {} for socket {}",
                    parent.display(),
                    socket_path.display()
                ),
            ));
        }
        target_meta
    } else if !parent_meta.is_dir() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!("socket parent {} is not a directory", parent.display()),
        ));
    } else {
        parent_meta
    };
    let expected_staged = parent.join(".gs000000").join("s");
    if expected_staged.as_os_str().len() >= 100 {
        if is_shared_sticky_temp_dir(parent, &effective_parent_meta)
            || effective_parent_meta.uid() != current_euid()
            || (effective_parent_meta.permissions().mode() & 0o077) != 0
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!(
                    "refusing to bind long socket path {} directly in non-private directory {}",
                    socket_path.display(),
                    parent.display()
                ),
            ));
        }
        let listener = std::os::unix::net::UnixListener::bind(socket_path)?;
        std::fs::set_permissions(socket_path, std::fs::Permissions::from_mode(0o600))?;
        listener.set_nonblocking(true)?;
        return Ok(listener);
    }
    let staging_dir = tempfile::Builder::new()
        .prefix(".gs")
        .rand_bytes(6)
        .tempdir_in(parent)?;
    std::fs::set_permissions(staging_dir.path(), std::fs::Permissions::from_mode(0o700))?;
    let staged_sock = staging_dir.path().join("s");
    let listener = std::os::unix::net::UnixListener::bind(&staged_sock)?;
    std::fs::set_permissions(&staged_sock, std::fs::Permissions::from_mode(0o600))?;
    std::fs::rename(&staged_sock, socket_path)?;
    listener.set_nonblocking(true)?;
    Ok(listener)
}

#[cfg(not(unix))]
fn bind_socket_with_private_permissions(socket_path: &Path) -> std::io::Result<UnixListener> {
    UnixListener::bind(socket_path)
}

fn socket_file_identity(socket_path: &Path) -> Option<(u64, u64)> {
    let meta = std::fs::symlink_metadata(socket_path).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some((meta.dev(), meta.ino()))
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        Some((0, 0))
    }
}

async fn run_daemon_accept_loop<S>(
    socket_path: &Path,
    engine: Arc<dyn GreinEngine>,
    shutdown_signal: S,
    bound_identity: &mut Option<(u64, u64)>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>>
where
    S: std::future::Future<Output = ()>,
{
    let _spawn_lock = if is_spawned_under_parent_lock() {
        None
    } else {
        let sock_for_lock = socket_path.to_path_buf();
        let guard = tokio::task::spawn_blocking(move || {
            crate::daemon_spawn::acquire_spawn_lock_for_direct_start(&sock_for_lock)
        })
        .await
        .map_err(|e| std::io::Error::other(format!("spawn lock task failed: {e}")))??;
        Some(guard)
    };

    let sock_for_prep = socket_path.to_path_buf();
    tokio::task::spawn_blocking(move || prepare_daemon_socket(&sock_for_prep))
        .await
        .map_err(|e| std::io::Error::other(format!("prepare socket task failed: {e}")))??;

    let pid_path = pid_path_for_socket(socket_path);
    let current_pid = std::process::id();
    let sock_for_bind = socket_path.to_path_buf();
    let pid_for_write = pid_path.clone();
    let cancelled = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let cancelled_write = Arc::clone(&cancelled);
    let cancelled_bind = Arc::clone(&cancelled);
    let pid_for_bind_err = pid_path.clone();

    struct CancelStartupGuard {
        cancelled: Arc<std::sync::atomic::AtomicBool>,
        pid_path: PathBuf,
        pid: u32,
        armed: bool,
    }
    impl Drop for CancelStartupGuard {
        fn drop(&mut self) {
            if !self.armed {
                return;
            }
            self.cancelled
                .store(true, std::sync::atomic::Ordering::SeqCst);
            let (path, pid) = (self.pid_path.clone(), self.pid);
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn_blocking(move || remove_pid_if_owned(&path, pid));
            }
        }
    }
    fn remove_pid_if_owned(path: &Path, pid: u32) {
        if crate::daemon_ctl::read_pid_file(path) == Some(pid) {
            let _ = std::fs::remove_file(path);
        }
    }
    let mut startup_guard = CancelStartupGuard {
        cancelled: Arc::clone(&cancelled),
        pid_path: pid_path.clone(),
        pid: current_pid,
        armed: true,
    };

    tokio::task::spawn_blocking(move || {
        write_pid_file(&pid_for_write, current_pid)?;
        if cancelled_write.load(std::sync::atomic::Ordering::SeqCst) {
            remove_pid_if_owned(&pid_for_write, current_pid);
        }
        Ok::<_, std::io::Error>(())
    })
    .await
    .map_err(|e| std::io::Error::other(format!("write pid file task failed: {e}")))??;

    #[cfg(unix)]
    let listener = {
        let bind_res = tokio::task::spawn_blocking(move || {
            let listener = bind_socket_with_private_permissions(&sock_for_bind)?;
            let Some(identity) = socket_file_identity(&sock_for_bind) else {
                let _ = std::fs::remove_file(&sock_for_bind);
                return Err(std::io::Error::other(format!(
                    "failed to inspect bound socket identity for {}",
                    sock_for_bind.display()
                )));
            };
            if cancelled_bind.load(std::sync::atomic::Ordering::SeqCst) {
                let _ = std::fs::remove_file(&sock_for_bind);
                remove_pid_if_owned(&pid_for_bind_err, current_pid);
                return Err(std::io::Error::new(
                    std::io::ErrorKind::Interrupted,
                    "daemon startup cancelled during socket bind",
                ));
            }
            Ok::<_, std::io::Error>((listener, identity))
        })
        .await;
        let (std_listener, identity) = match bind_res {
            Ok(Ok(pair)) => pair,
            Ok(Err(err)) => {
                let p = pid_path.clone();
                let _ =
                    tokio::task::spawn_blocking(move || remove_pid_if_owned(&p, current_pid)).await;
                startup_guard.armed = false;
                return Err(err.into());
            }
            Err(err) => {
                let p = pid_path.clone();
                let _ =
                    tokio::task::spawn_blocking(move || remove_pid_if_owned(&p, current_pid)).await;
                startup_guard.armed = false;
                return Err(
                    std::io::Error::other(format!("bind socket task failed: {err}")).into(),
                );
            }
        };
        *bound_identity = Some(identity);
        match UnixListener::from_std(std_listener) {
            Ok(listener) => listener,
            Err(err) => {
                let (s, p) = (socket_path.to_path_buf(), pid_path.clone());
                let _ = tokio::task::spawn_blocking(move || {
                    if socket_file_identity(&s) == Some(identity) {
                        let _ = std::fs::remove_file(&s);
                    }
                    remove_pid_if_owned(&p, current_pid);
                })
                .await;
                *bound_identity = None;
                startup_guard.armed = false;
                return Err(err.into());
            }
        }
    };
    #[cfg(not(unix))]
    let listener = {
        let listener = bind_socket_with_private_permissions(socket_path)?;
        *bound_identity = socket_file_identity(socket_path);
        listener
    };
    startup_guard.armed = false;
    drop(_spawn_lock);
    tokio::pin!(shutdown_signal);
    let conn_semaphore = Arc::new(Semaphore::new(MAX_CONCURRENT_CONNECTIONS));
    let mut conn_tasks = tokio::task::JoinSet::new();

    loop {
        tokio::select! {
            _ = conn_tasks.join_next(), if !conn_tasks.is_empty() => {}
            result = listener.accept() => {
                match result {
                    Ok((stream, _addr)) => {
                        let Ok(_permit) = Arc::clone(&conn_semaphore).try_acquire_owned() else {
                            tracing::warn!(
                                max_connections = MAX_CONCURRENT_CONNECTIONS,
                                "rejecting daemon socket connection: limit reached"
                            );
                            drop(stream);
                            continue;
                        };
                        let engine = Arc::clone(&engine);
                        conn_tasks.spawn(async move {
                            let _permit = _permit;
                            let (reader, mut writer) = stream.into_split();
                            let mut buf_reader = BufReader::new(reader);
                            let mut line = String::new();
                            loop {
                                match read_bounded_line(&mut buf_reader, &mut line, MAX_NDJSON_FRAME_BYTES).await {
                                    Ok(0) => break,
                                    Ok(_) => {}
                                    Err(err) => {
                                        if err.kind() == std::io::ErrorKind::InvalidData {
                                            let resp = json!({
                                                "jsonrpc": "2.0",
                                                "id": Value::Null,
                                                "error": {"code": -32600, "message": err.to_string()}
                                            });
                                            let _ = write_frame_with_timeout(&mut writer, format!("{resp}\n").as_bytes()).await;
                                        }
                                        break;
                                    }
                                }
                                let trimmed = line.trim();
                                if trimmed.is_empty() {
                                    continue;
                                }
                                if trimmed.starts_with('{') {
                                    if let Some(id) = parse_subscribe_events_id(trimmed) {
                                        match engine.subscribe_events().await {
                                            Ok(Some(mut rx)) => {
                                                let ack = json!({
                                                    "jsonrpc": "2.0",
                                                    "id": id,
                                                    "result": {"subscribed": true}
                                                });
                                                if write_frame_with_timeout(&mut writer, format!("{ack}\n").as_bytes()).await.is_err() {
                                                    break;
                                                }
                                                let mut buf = Vec::with_capacity(NDJSON_BURST_INITIAL_CAP);
                                                let mut eof_buf = [0u8; 64];
                                                loop {
                                                    let first = tokio::select! {
                                                        maybe_ev = rx.recv() => match maybe_ev {
                                                            Some(ev) => ev,
                                                            None => break,
                                                        },
                                                        read_res = buf_reader.read(&mut eof_buf) => match read_res {
                                                            Ok(0) | Err(_) => break,
                                                            Ok(_) => continue,
                                                        },
                                                    };
                                                    if serde_json::to_writer(&mut buf, &first).is_ok() {
                                                        buf.push(b'\n');
                                                    } else {
                                                        buf.clear();
                                                    }
                                                    for _ in 0..NDJSON_BURST_MAX_EVENTS {
                                                        let Ok(ev) = rx.try_recv() else {
                                                            break;
                                                        };
                                                        let start = buf.len();
                                                        if serde_json::to_writer(&mut buf, &ev).is_ok() {
                                                            buf.push(b'\n');
                                                        } else {
                                                            buf.truncate(start);
                                                        }
                                                    }
                                                    if !buf.is_empty()
                                                        && write_frame_with_timeout(&mut writer, &buf).await.is_err()
                                                    {
                                                        break;
                                                    }
                                                    buf.clear();
                                                    if buf.capacity() > NDJSON_BURST_MAX_RETAINED_CAP {
                                                        buf.shrink_to(NDJSON_BURST_INITIAL_CAP);
                                                    }
                                                }
                                            }
                                            Ok(None) => {
                                                let err = json!({
                                                    "jsonrpc": "2.0",
                                                    "id": id,
                                                    "error": {"code": -32000, "message": "event stream unavailable"}
                                                });
                                                if write_frame_with_timeout(&mut writer, format!("{err}\n").as_bytes()).await.is_err() {
                                                    break;
                                                }
                                            }
                                            Err(e) => {
                                                let code = match e {
                                                    crate::engine::EngineError::InvalidParams(_) => -32602,
                                                    crate::engine::EngineError::NotFound(_) => -32004,
                                                    crate::engine::EngineError::Protocol(_) => -32600,
                                                    crate::engine::EngineError::Storage(_)
                                                    | crate::engine::EngineError::Transport(_) => -32000,
                                                };
                                                let err = json!({
                                                    "jsonrpc": "2.0",
                                                    "id": id,
                                                    "error": {"code": code, "message": e.to_string()}
                                                });
                                                if write_frame_with_timeout(&mut writer, format!("{err}\n").as_bytes()).await.is_err() {
                                                    break;
                                                }
                                            }
                                        }
                                        break;
                                    }
                                    let response = format!("{}\n", dispatch_json_rpc(engine.as_ref(), trimmed).await);
                                    if write_frame_with_timeout(&mut writer, response.as_bytes()).await.is_err() {
                                        break;
                                    }
                                } else {
                                    let response = handle_legacy(engine.as_ref(), trimmed).await;
                                    if write_frame_with_timeout(&mut writer, response.as_bytes()).await.is_err() {
                                        break;
                                    }
                                }
                            }
                        });
                    }
                    Err(e) => {
                        eprintln!("Socket accept error (retrying): {e}");
                        tokio::select! {
                            _ = tokio::time::sleep(std::time::Duration::from_millis(25)) => {}
                            _ = &mut shutdown_signal => {
                                break;
                            }
                        }
                    }
                }
            }
            _ = &mut shutdown_signal => {
                break;
            }
        }
    }

    conn_tasks.abort_all();
    while conn_tasks.join_next().await.is_some() {}

    Ok(())
}

pub(crate) async fn run_daemon_with_engine_until<S, F, Fut>(
    socket_path: PathBuf,
    engine: Arc<dyn GreinEngine>,
    shutdown_signal: S,
    on_shutdown: F,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>>
where
    S: std::future::Future<Output = ()>,
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    let mut bound_identity = None;
    let res =
        run_daemon_accept_loop(&socket_path, engine, shutdown_signal, &mut bound_identity).await;

    if let Some(expected_id) = bound_identity {
        let sock_for_cleanup = socket_path.clone();
        let _ = tokio::task::spawn_blocking(move || {
            if socket_file_identity(&sock_for_cleanup) == Some(expected_id) {
                let _ = std::fs::remove_file(&sock_for_cleanup);
            }
        })
        .await;
    }
    on_shutdown().await;
    if bound_identity.is_some() {
        let pid_path = pid_path_for_socket(&socket_path);
        let current_pid = std::process::id();
        let _ = tokio::task::spawn_blocking(move || {
            if crate::daemon_ctl::read_pid_file(&pid_path) == Some(current_pid) {
                let _ = std::fs::remove_file(&pid_path);
            }
        })
        .await;
    }

    res
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_pid_file_sets_0600_and_overwrites_safely_without_pre_truncating() {
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::tempdir().expect("tempdir");
        let pid_path = temp.path().join("daemon.pid");
        std::fs::write(&pid_path, "99999999\n").expect("seed pid");
        std::fs::set_permissions(&pid_path, std::fs::Permissions::from_mode(0o644))
            .expect("chmod 644");

        write_pid_file(&pid_path, 42).expect("write pid");
        assert_eq!(std::fs::read_to_string(&pid_path).unwrap(), "42\n");
        let mode = std::fs::symlink_metadata(&pid_path)
            .expect("meta")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }

    #[cfg(unix)]
    #[test]
    fn shared_sticky_temp_dir_detected_for_tmp_and_private_dir_rejected() {
        let tmp_meta = std::fs::metadata("/tmp").expect("/tmp meta");
        assert!(is_shared_sticky_temp_dir(Path::new("/tmp"), &tmp_meta));

        let temp = tempfile::tempdir().expect("tempdir");
        let private_meta = std::fs::metadata(temp.path()).expect("tempdir meta");
        assert!(!is_shared_sticky_temp_dir(temp.path(), &private_meta));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn bind_socket_succeeds_atomically_via_short_staging_dir_even_for_long_filename_in_tmp() {
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::Builder::new()
            .prefix("gs-")
            .tempdir_in("/tmp")
            .expect("tempdir");
        let sock_path = temp.path().join("daemon.sock");
        let _listener =
            bind_socket_with_private_permissions(&sock_path).expect("bind socket via staging dir");
        let mode = std::fs::symlink_metadata(&sock_path)
            .expect("sock meta")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn bind_socket_refuses_long_path_in_sticky_shared_dir() {
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::Builder::new()
            .prefix("gs-")
            .tempdir_in("/tmp")
            .expect("tempdir");
        let sticky_dir = temp.path().join("a".repeat(95));
        std::fs::create_dir(&sticky_dir).expect("mkdir sticky");
        std::fs::set_permissions(&sticky_dir, std::fs::Permissions::from_mode(0o1777))
            .expect("chmod 1777");
        let sock_path = sticky_dir.join("daemon.sock");
        assert!(sock_path.as_os_str().len() > 100);

        let err = bind_socket_with_private_permissions(&sock_path)
            .expect_err("long socket path in sticky dir must fail closed");
        assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);

        let sticky_meta = std::fs::metadata(&sticky_dir).expect("sticky meta");
        assert!(!is_shared_sticky_temp_dir(&sticky_dir, &sticky_meta));
        let tmp_meta = std::fs::metadata("/tmp").expect("/tmp meta");
        assert!(is_shared_sticky_temp_dir(Path::new("/tmp"), &tmp_meta));
    }

    #[cfg(unix)]
    #[test]
    fn bind_socket_refuses_symlinked_non_temp_parent() {
        let temp = tempfile::tempdir().expect("tempdir");
        let real_parent = temp.path().join("real-dir");
        std::fs::create_dir(&real_parent).expect("mkdir real parent");
        let link_parent = temp.path().join("link-dir");
        std::os::unix::fs::symlink(&real_parent, &link_parent).expect("symlink parent");
        let sock_path = link_parent.join("daemon.sock");

        let err = bind_socket_with_private_permissions(&sock_path)
            .expect_err("symlinked non-temp parent must be rejected");
        assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
        assert!(err.to_string().contains("symlinked parent directory"));
    }

    #[cfg(unix)]
    #[test]
    fn bind_socket_refuses_non_directory_parent() {
        let temp = tempfile::tempdir().expect("tempdir");
        let file_parent = temp.path().join("not-a-dir");
        std::fs::write(&file_parent, "file").expect("write file");
        let sock_path = file_parent.join("daemon.sock");

        let err = bind_socket_with_private_permissions(&sock_path)
            .expect_err("non-directory parent must be rejected");
        assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
    }
}
