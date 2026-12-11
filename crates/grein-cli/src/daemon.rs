use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;

use crate::engine::{dispatch_json_rpc, GreinEngine, InProcessEngine};

pub(crate) const MAX_NDJSON_FRAME_BYTES: usize = 16 * 1024 * 1024;
pub(crate) const SPAWN_LOCK_PPID_ENV: &str = "GREIN_DAEMON_LOCK_PPID";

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

    match std::fs::symlink_metadata(parent) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                #[cfg(unix)]
                if let Ok(target_meta) = std::fs::metadata(parent) {
                    if target_meta.is_dir() && is_shared_sticky_temp_dir(parent, &target_meta) {
                        return Ok(());
                    }
                }
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    format!("refusing symlink runtime directory {}", parent.display()),
                ));
            }
            if !meta.is_dir() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::AlreadyExists,
                    format!("runtime path {} is not a directory", parent.display()),
                ));
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::{MetadataExt, PermissionsExt};
                if is_shared_sticky_temp_dir(parent, &meta) {
                    return Ok(());
                }
                let expected_uid = current_euid();
                if meta.uid() != expected_uid {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::PermissionDenied,
                        format!(
                            "runtime directory {} is owned by uid {}, expected {}",
                            parent.display(),
                            meta.uid(),
                            expected_uid
                        ),
                    ));
                }
                if (meta.permissions().mode() & 0o077) != 0 {
                    std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))?;
                }
            }
            Ok(())
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            let mut builder = std::fs::DirBuilder::new();
            builder.recursive(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            builder.create(parent)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::{MetadataExt, PermissionsExt};
                let meta = std::fs::symlink_metadata(parent)?;
                if meta.file_type().is_symlink() || !meta.is_dir() {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::PermissionDenied,
                        format!("refusing unsafe runtime directory {}", parent.display()),
                    ));
                }
                let expected_uid = current_euid();
                if meta.uid() != expected_uid {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::PermissionDenied,
                        format!(
                            "runtime directory {} is owned by uid {}, expected {}",
                            parent.display(),
                            meta.uid(),
                            expected_uid
                        ),
                    ));
                }
                if (meta.permissions().mode() & 0o077) != 0 {
                    std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))?;
                }
            }
            Ok(())
        }
        Err(err) => Err(err),
    }
}

fn write_pid_file(pid_path: &Path, pid: u32) -> std::io::Result<()> {
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    let mut file = match opts.open(pid_path) {
        Ok(f) => f,
        #[cfg(unix)]
        Err(err) if err.raw_os_error() == Some(libc::ELOOP) => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!("refusing symlink pid path {}", pid_path.display()),
            ));
        }
        Err(err) => return Err(err),
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let meta = file.metadata()?;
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
        if (meta.permissions().mode() & 0o077) != 0 {
            file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        }
    }
    writeln!(file, "{pid}")?;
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
    prepare_daemon_socket(&socket_path)?;
    let engine = Arc::new(InProcessEngine::open(&db_path)?);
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
    run_daemon_with_engine_until(
        socket_path,
        engine,
        daemon_shutdown_signal(),
        || async {},
    )
    .await
}

fn is_spawned_under_parent_lock() -> bool {
    #[cfg(unix)]
    {
        let raw = std::env::var(SPAWN_LOCK_PPID_ENV).ok();
        std::env::remove_var(SPAWN_LOCK_PPID_ENV);
        if let Some(ppid_str) = raw {
            if let Ok(expected_ppid) = ppid_str.trim().parse::<u32>() {
                return expected_ppid == std::os::unix::process::parent_id();
            }
        }
    }
    false
}

fn bind_socket_with_private_permissions(socket_path: &Path) -> std::io::Result<UnixListener> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let parent = socket_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let staging_dir = tempfile::Builder::new().prefix(".gs").tempdir_in(parent)?;
        std::fs::set_permissions(staging_dir.path(), std::fs::Permissions::from_mode(0o700))?;
        let staged_sock = staging_dir.path().join("s");
        if staged_sock.as_os_str().len() < 100 {
            let listener = UnixListener::bind(&staged_sock)?;
            std::fs::set_permissions(&staged_sock, std::fs::Permissions::from_mode(0o600))?;
            std::fs::rename(&staged_sock, socket_path)?;
            return Ok(listener);
        }
        let listener = UnixListener::bind(socket_path)?;
        std::fs::set_permissions(socket_path, std::fs::Permissions::from_mode(0o600))?;
        Ok(listener)
    }
    #[cfg(not(unix))]
    {
        UnixListener::bind(socket_path)
    }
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
        Some(crate::daemon_spawn::acquire_spawn_lock_for_direct_start(
            socket_path,
        )?)
    };

    prepare_daemon_socket(socket_path)?;

    let listener = bind_socket_with_private_permissions(socket_path)?;
    *bound_identity = socket_file_identity(socket_path);
    let pid_path = pid_path_for_socket(socket_path);
    write_pid_file(&pid_path, std::process::id())?;
    drop(_spawn_lock);
    tokio::pin!(shutdown_signal);
    let mut conn_tasks = tokio::task::JoinSet::new();

    loop {
        tokio::select! {
            _ = conn_tasks.join_next(), if !conn_tasks.is_empty() => {}
            result = listener.accept() => {
                match result {
                    Ok((stream, _addr)) => {
                        let engine = Arc::clone(&engine);
                        conn_tasks.spawn(async move {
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
                                            let _ = writer.write_all(format!("{resp}\n").as_bytes()).await;
                                            let _ = writer.flush().await;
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
                                                if writer.write_all(format!("{ack}\n").as_bytes()).await.is_err()
                                                    || writer.flush().await.is_err()
                                                {
                                                    break;
                                                }
                                                while let Some(ev) = rx.recv().await {
                                                    let Ok(encoded) = serde_json::to_string(&ev) else {
                                                        continue;
                                                    };
                                                    if writer.write_all(format!("{encoded}\n").as_bytes()).await.is_err()
                                                        || writer.flush().await.is_err()
                                                    {
                                                        break;
                                                    }
                                                }
                                            }
                                            Ok(None) => {
                                                let err = json!({
                                                    "jsonrpc": "2.0",
                                                    "id": id,
                                                    "error": {"code": -32000, "message": "event stream unavailable"}
                                                });
                                                let _ = writer.write_all(format!("{err}\n").as_bytes()).await;
                                                let _ = writer.flush().await;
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
                                                let _ = writer.write_all(format!("{err}\n").as_bytes()).await;
                                                let _ = writer.flush().await;
                                            }
                                        }
                                        break;
                                    }
                                    let response = format!("{}\n", dispatch_json_rpc(engine.as_ref(), trimmed).await);
                                    if writer.write_all(response.as_bytes()).await.is_err()
                                        || writer.flush().await.is_err()
                                    {
                                        break;
                                    }
                                } else {
                                    let response = handle_legacy(engine.as_ref(), trimmed).await;
                                    if writer.write_all(response.as_bytes()).await.is_err()
                                        || writer.flush().await.is_err()
                                    {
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
        if socket_file_identity(&socket_path) == Some(expected_id) {
            let _ = std::fs::remove_file(&socket_path);
        }
    }
    on_shutdown().await;
    if bound_identity.is_some() {
        let pid_path = pid_path_for_socket(&socket_path);
        if crate::daemon_ctl::read_pid_file(&pid_path) == Some(std::process::id()) {
            let _ = std::fs::remove_file(&pid_path);
        }
    }

    res
}
