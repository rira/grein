use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;

use crate::engine::{dispatch_json_rpc, GreinEngine, InProcessEngine};

#[cfg(unix)]
pub(crate) fn current_euid() -> u32 {
    extern "C" {
        fn geteuid() -> u32;
    }
    // SAFETY: `geteuid` has no preconditions and cannot fail.
    unsafe { geteuid() }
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
    match std::fs::symlink_metadata(pid_path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    format!("refusing symlink pid path {}", pid_path.display()),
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
                            "pid file {} is owned by uid {}, expected {}",
                            pid_path.display(),
                            meta.uid(),
                            expected_uid
                        ),
                    ));
                }
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(err),
    }

    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(pid_path)?;
    writeln!(file, "{pid}")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(pid_path, std::fs::Permissions::from_mode(0o600));
    }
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

async fn run_daemon_accept_loop<S>(
    socket_path: &Path,
    engine: Arc<dyn GreinEngine>,
    shutdown_signal: S,
    bound: &mut bool,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>>
where
    S: std::future::Future<Output = ()>,
{
    prepare_daemon_socket(socket_path)?;

    let listener = UnixListener::bind(socket_path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(socket_path, std::fs::Permissions::from_mode(0o600))?;
    }
    *bound = true;
    let pid_path = pid_path_for_socket(socket_path);
    write_pid_file(&pid_path, std::process::id())?;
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
                            let mut lines = BufReader::new(reader).lines();
                            while let Ok(Some(line)) = lines.next_line().await {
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
    let mut bound = false;
    let res = run_daemon_accept_loop(&socket_path, engine, shutdown_signal, &mut bound).await;

    if bound && std::fs::symlink_metadata(&socket_path).is_ok() {
        let _ = std::fs::remove_file(&socket_path);
    }
    on_shutdown().await;
    if bound {
        let pid_path = pid_path_for_socket(&socket_path);
        if crate::daemon_ctl::read_pid_file(&pid_path) == Some(std::process::id()) {
            let _ = std::fs::remove_file(&pid_path);
        }
    }

    res
}

#[cfg(test)]
mod global_path_tests {
    use super::*;

    #[test]
    fn default_paths_resolve_to_global_state_and_socket_locations() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _xdg = crate::test_env::isolate_xdg_blocking(temp.path());

        assert_eq!(default_state_dir(), grein_core::paths::global_state_dir());
        assert_eq!(default_db_path(), grein_core::paths::global_session_db_path());
        assert_eq!(
            default_socket_path(),
            grein_core::paths::global_daemon_socket_path()
        );
        assert_eq!(
            default_daemon_log_path(),
            grein_core::paths::global_daemon_log_path()
        );
        assert_eq!(
            default_db_path().file_name().and_then(|n| n.to_str()),
            Some("session.db")
        );
        assert_eq!(
            default_socket_path().file_name().and_then(|n| n.to_str()),
            Some("daemon.sock")
        );
        assert_eq!(
            default_daemon_log_path().file_name().and_then(|n| n.to_str()),
            Some("daemon.log")
        );
    }

    #[test]
    fn resolve_workspace_anchor_prefers_nested_shadow_over_outer_git_repo() {
        let temp = tempfile::tempdir().expect("tempdir");
        let outer_repo = temp.path().join("outer-git-repo");
        std::fs::create_dir_all(&outer_repo).expect("mkdir outer");
        for args in [
            vec!["init"],
            vec!["config", "user.name", "Grein Test"],
            vec!["config", "user.email", "test@grein.dev"],
        ] {
            let status = std::process::Command::new("git")
                .args(&args)
                .current_dir(&outer_repo)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_SYSTEM", "/dev/null")
                .status()
                .expect("git");
            assert!(status.success());
        }
        std::fs::write(outer_repo.join("root.txt"), "outer\n").expect("write");
        for args in [vec!["add", "."], vec!["commit", "-m", "init"]] {
            let status = std::process::Command::new("git")
                .args(&args)
                .current_dir(&outer_repo)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_SYSTEM", "/dev/null")
                .status()
                .expect("git");
            assert!(status.success());
        }

        let primary_non_git = temp.path().join("plain-primary");
        std::fs::create_dir_all(primary_non_git.join("sub")).expect("mkdir primary");
        std::fs::write(primary_non_git.join("sub/file.txt"), "shadowed\n").expect("write");
        let canon_primary = std::fs::canonicalize(&primary_non_git).expect("canon primary");

        let shadow_base = outer_repo.join(".cache/grein/shadow/plain-key");
        let snap = grein_workspace::shadow::ShadowSnapshot::create_in_base(
            &primary_non_git,
            &shadow_base,
            "thread-nested",
        )
        .expect("create nested shadow");

        assert_eq!(resolve_workspace_anchor(snap.shadow_path()), canon_primary);
        assert_eq!(
            resolve_workspace_anchor(&snap.shadow_path().join("sub")),
            canon_primary
        );
    }

    #[test]
    fn ensure_secure_socket_parent_sets_0700_tightens_perms_rejects_symlinks_and_allows_tmp() {
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::tempdir().expect("tempdir");

        // Creating missing runtime directory enforces 0o700.
        let new_run = temp.path().join("new-run");
        ensure_secure_socket_parent(&new_run.join("daemon.sock")).expect("create 0700 dir");
        let new_mode = std::fs::symlink_metadata(&new_run)
            .expect("meta")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(new_mode, 0o700);

        // Over-permissive user-owned directory is tightened to 0o700.
        let loose_run = temp.path().join("loose-run");
        std::fs::create_dir_all(&loose_run).expect("mkdir loose");
        std::fs::set_permissions(&loose_run, std::fs::Permissions::from_mode(0o755))
            .expect("chmod 755");
        ensure_secure_socket_parent(&loose_run.join("daemon.sock")).expect("tighten 0755 -> 0700");
        let tightened = std::fs::symlink_metadata(&loose_run)
            .expect("meta")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(tightened, 0o700);

        // Symlinked runtime directory is refused.
        let link_run = temp.path().join("link-run");
        std::os::unix::fs::symlink(&new_run, &link_run).expect("symlink dir");
        let sym_err = ensure_secure_socket_parent(&link_run.join("daemon.sock"))
            .expect_err("symlink runtime dir must be rejected");
        assert_eq!(sym_err.kind(), std::io::ErrorKind::PermissionDenied);

        // Shared sticky /tmp parent does not fail or attempt chmod.
        ensure_secure_socket_parent(Path::new("/tmp/grein-test-tmp-sock.sock"))
            .expect("/tmp socket parent must be allowed");
    }

    #[test]
    fn prepare_daemon_socket_rejects_symlinks_including_broken_symlinks() {
        let temp = tempfile::tempdir().expect("tempdir");
        let target = temp.path().join("do-not-touch.txt");
        std::fs::write(&target, "preserve\n").expect("write target");

        let live_sym = temp.path().join("live.sock");
        std::os::unix::fs::symlink(&target, &live_sym).expect("live symlink");
        let err_live = prepare_daemon_socket(&live_sym).expect_err("reject live symlink");
        assert_eq!(err_live.kind(), std::io::ErrorKind::PermissionDenied);
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "preserve\n");

        let broken_sym = temp.path().join("broken.sock");
        std::os::unix::fs::symlink(temp.path().join("missing"), &broken_sym)
            .expect("broken symlink");
        let err_broken = prepare_daemon_socket(&broken_sym).expect_err("reject broken symlink");
        assert_eq!(err_broken.kind(), std::io::ErrorKind::PermissionDenied);
        assert!(std::fs::symlink_metadata(&broken_sym).is_ok());
    }

    #[tokio::test]
    async fn bound_daemon_socket_and_pid_have_0600_perms_and_reject_symlinked_pid() {
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::tempdir().expect("tempdir");
        let sock = temp.path().join("perm.sock");
        let pid_path = pid_path_for_socket(&sock);
        let engine = Arc::new(InProcessEngine::in_memory().expect("in-memory engine"));
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();

        let sock_clone = sock.clone();
        let eng_clone = Arc::clone(&engine);
        let handle = tokio::spawn(async move {
            run_daemon_with_engine_until(
                sock_clone,
                eng_clone,
                async move {
                    let _ = rx.await;
                },
                || async {},
            )
            .await
        });

        for _ in 0..100 {
            if std::fs::symlink_metadata(&pid_path).is_ok() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(15)).await;
        }
        let sock_mode = std::fs::symlink_metadata(&sock)
            .expect("sock meta")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(sock_mode, 0o600, "bound daemon.sock must have 0o600 mode");
        let pid_mode = std::fs::symlink_metadata(&pid_path)
            .expect("pid meta")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(pid_mode, 0o600, "pid file must have 0o600 mode");

        let _ = tx.send(());
        handle.await.expect("join").expect("clean daemon exit");

        // Symlinked pid_path must be rejected without modifying symlink target.
        let secret = temp.path().join("secret.txt");
        std::fs::write(&secret, "untouched\n").expect("write secret");
        std::os::unix::fs::symlink(&secret, &pid_path).expect("symlink pid");
        let err = run_daemon_with_engine_until(
            sock.clone(),
            engine,
            std::future::pending::<()>(),
            || async {},
        )
        .await
        .expect_err("symlink pid_path must fail");
        assert!(err.to_string().contains("symlink pid path"));
        assert_eq!(std::fs::read_to_string(&secret).unwrap(), "untouched\n");
    }
}

#[cfg(test)]
#[path = "daemon_tests.rs"]
mod tests;
