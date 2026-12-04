use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;

use crate::engine::{dispatch_json_rpc, GreinEngine, InProcessEngine};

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
    if let Some(root) = grein_workspace::worktrees::resolve_primary_repo_root(cwd) {
        return root;
    }
    let canonical = cwd.canonicalize().unwrap_or_else(|_| cwd.to_path_buf());
    for ancestor in canonical.ancestors() {
        if let Some(primary_root) = read_shadow_primary_root(ancestor) {
            return primary_root;
        }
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
    if socket_path.exists() {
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
    if let Some(parent) = socket_path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }

    let listener = UnixListener::bind(socket_path)?;
    *bound = true;
    let pid_path = pid_path_for_socket(socket_path);
    let _ = std::fs::write(&pid_path, format!("{}\n", std::process::id()));
    tokio::pin!(shutdown_signal);

    loop {
        tokio::select! {
            result = listener.accept() => {
                match result {
                    Ok((stream, _addr)) => {
                        let engine = Arc::clone(&engine);
                        tokio::spawn(async move {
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
                        eprintln!("Socket error: {e}");
                        break;
                    }
                }
            }
            _ = &mut shutdown_signal => {
                break;
            }
        }
    }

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

    if bound {
        if socket_path.exists() {
            let _ = std::fs::remove_file(&socket_path);
        }
        let pid_path = pid_path_for_socket(&socket_path);
        if crate::daemon_ctl::read_pid_file(&pid_path) == Some(std::process::id()) {
            let _ = std::fs::remove_file(&pid_path);
        }
    }
    on_shutdown().await;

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
}

#[cfg(test)]
#[path = "daemon_tests.rs"]
mod tests;
