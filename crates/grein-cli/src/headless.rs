use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use grein_core::model::Thread;
use grein_core::storage::sqlite::SqliteStorage;
use serde::{Deserialize, Serialize};

use crate::args::{AgentsArgs, StatusArgs, ThreadsArgs};
use crate::daemon::{default_db_path, default_socket_path, default_state_dir};
use crate::daemon_ctl::{is_owned_non_symlink_socket_meta, verify_peer_euid};
use crate::discovery::{resolve_agents_configuration, AcpAgent, AcpAgentKind, DiscoveryError};
use crate::engine::{EngineError, ThreadSummary, UnixSocketEngineClient};

const DAEMON_CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);
const DAEMON_REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ThreadOutput {
    pub thread_id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_name: Option<String>,
    pub parent_node_id: String,
    pub active_leaf_id: String,
    pub merged: bool,
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StatusOutput {
    pub workspace_mode: String,
    pub state_dir: PathBuf,
    pub db_path: PathBuf,
    pub socket_path: PathBuf,
    pub socket_reachable: bool,
    pub thread_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentOutput {
    pub kind: String,
    pub executable_path: PathBuf,
}

pub type ThreadListReader =
    Arc<dyn Fn(&Path) -> Result<Vec<ThreadOutput>, EngineError> + Send + Sync>;
pub type AgentConfigResolver =
    Arc<dyn Fn(Option<&Path>) -> Result<Vec<AcpAgent>, DiscoveryError> + Send + Sync>;

pub struct HeadlessDeps {
    pub cwd: PathBuf,
    pub state_dir: PathBuf,
    pub default_db_path: PathBuf,
    pub default_socket_path: PathBuf,
    pub list_threads_read_only: ThreadListReader,
    pub resolve_agents: AgentConfigResolver,
}

fn thread_output_from_summary(s: ThreadSummary) -> ThreadOutput {
    ThreadOutput {
        thread_id: s.thread_id,
        title: s.title,
        custom_name: s.custom_name,
        parent_node_id: s.parent_node_id,
        active_leaf_id: s.active_leaf_id,
        merged: s.merged,
        status: serde_json::to_string(&s.status)
            .map(|raw| raw.trim_matches('"').to_string())
            .unwrap_or_else(|_| "idle".to_string()),
    }
}

fn thread_output_from_model(t: Thread) -> ThreadOutput {
    ThreadOutput {
        thread_id: t.id.0.to_string(),
        title: t.title,
        custom_name: t.custom_name,
        parent_node_id: t.parent_node_id.0.to_string(),
        active_leaf_id: t.active_leaf_id.0.to_string(),
        merged: t.merged,
        status: serde_json::to_string(&t.status)
            .map(|raw| raw.trim_matches('"').to_string())
            .unwrap_or_else(|_| "idle".to_string()),
    }
}

pub(crate) fn read_threads_read_only(db_path: &Path) -> Result<Vec<ThreadOutput>, EngineError> {
    let storage =
        SqliteStorage::open_read_only(db_path).map_err(|e| EngineError::Storage(e.to_string()))?;
    let threads = storage
        .list_threads()
        .map_err(|e| EngineError::Storage(e.to_string()))?;
    Ok(threads.into_iter().map(thread_output_from_model).collect())
}

pub(crate) async fn connect_live_daemon(
    socket_path: &Path,
) -> Result<Option<UnixSocketEngineClient>, EngineError> {
    let meta = match tokio::fs::symlink_metadata(socket_path).await {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) if err.kind() == io::ErrorKind::PermissionDenied => {
            return Err(EngineError::Transport(format!(
                "permission denied inspecting daemon socket {}: {err}",
                socket_path.display()
            )));
        }
        Err(_) => return Ok(None),
    };
    if !is_owned_non_symlink_socket_meta(&meta) {
        return Err(EngineError::Transport(format!(
            "refusing untrusted or non-socket daemon path {}",
            socket_path.display()
        )));
    }
    let stream = match tokio::time::timeout(
        DAEMON_CONNECT_TIMEOUT,
        tokio::net::UnixStream::connect(socket_path),
    )
    .await
    {
        Ok(Ok(stream)) => stream,
        Ok(Err(err))
            if matches!(
                err.kind(),
                io::ErrorKind::ConnectionRefused | io::ErrorKind::NotFound
            ) =>
        {
            return Ok(None);
        }
        Ok(Err(err)) => {
            return Err(EngineError::Transport(format!(
                "failed to connect to daemon socket {}: {err}",
                socket_path.display()
            )));
        }
        Err(_) => {
            return Err(EngineError::Transport(format!(
                "timed out connecting to daemon socket {}",
                socket_path.display()
            )));
        }
    };
    verify_peer_euid(&stream).map_err(|err| {
        EngineError::Transport(format!(
            "daemon socket {} peer verification failed: {err}",
            socket_path.display()
        ))
    })?;
    UnixSocketEngineClient::from_verified_stream(socket_path.to_path_buf(), stream).map(Some)
}

async fn query_client_threads(
    client: &UnixSocketEngineClient,
) -> Result<Vec<ThreadOutput>, EngineError> {
    let summaries = client
        .list_threads_single_conn(DAEMON_REQUEST_TIMEOUT)
        .await?;
    Ok(summaries
        .into_iter()
        .map(thread_output_from_summary)
        .collect())
}

impl HeadlessDeps {
    pub fn from_env() -> Self {
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        Self {
            state_dir: default_state_dir(),
            default_db_path: default_db_path(),
            default_socket_path: default_socket_path(),
            cwd,
            list_threads_read_only: Arc::new(read_threads_read_only),
            resolve_agents: Arc::new(|config| resolve_agents_configuration(config, None)),
        }
    }
}

pub async fn collect_threads_output_with(
    args: &ThreadsArgs,
    deps: &HeadlessDeps,
) -> Result<Vec<ThreadOutput>, Box<dyn std::error::Error + Send + Sync>> {
    let db_path = args
        .db
        .clone()
        .unwrap_or_else(|| deps.default_db_path.clone());
    let wants_daemon_socket =
        args.db.is_none() || args.db.as_deref() == Some(deps.default_db_path.as_path());
    let db_exists = tokio::fs::try_exists(&db_path).await.unwrap_or(false);
    if wants_daemon_socket {
        let client_opt = match connect_live_daemon(&deps.default_socket_path).await {
            Ok(opt) => opt,
            Err(err) => {
                if !db_exists {
                    return Err(io::Error::other(format!(
                        "failed to connect to daemon socket {}: {err}",
                        deps.default_socket_path.display()
                    ))
                    .into());
                }
                tracing::warn!(
                    socket = %deps.default_socket_path.display(),
                    error = %err,
                    "failed to connect to daemon socket; falling back to read-only db"
                );
                None
            }
        };
        if let Some(client) = client_opt {
            match query_client_threads(&client).await {
                Ok(threads) => return Ok(threads),
                Err(err) => {
                    if !db_exists {
                        return Err(io::Error::other(format!(
                            "failed to list threads via daemon socket {}: {err}",
                            deps.default_socket_path.display()
                        ))
                        .into());
                    }
                    tracing::warn!(
                        socket = %deps.default_socket_path.display(),
                        error = %err,
                        "failed to list threads via live daemon socket; falling back to read-only db"
                    );
                }
            }
        }
    }
    if !db_exists {
        return Ok(Vec::new());
    }
    let reader = Arc::clone(&deps.list_threads_read_only);
    let db_for_task = db_path.clone();
    let threads = tokio::task::spawn_blocking(move || (reader)(&db_for_task))
        .await
        .map_err(|e| io::Error::other(format!("read-only db task failed: {e}")))?
        .map_err(|e| io::Error::other(format!("{e:?}")))?;
    Ok(threads)
}

pub async fn collect_threads_output(
    args: &ThreadsArgs,
) -> Result<Vec<ThreadOutput>, Box<dyn std::error::Error + Send + Sync>> {
    collect_threads_output_with(args, &HeadlessDeps::from_env()).await
}

pub async fn handle_threads_with(
    args: &ThreadsArgs,
    deps: &HeadlessDeps,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let threads = collect_threads_output_with(args, deps).await?;

    if args.json {
        let json = serde_json::to_string_pretty(&threads)?;
        println!("{json}");
    } else if threads.is_empty() {
        println!("No threads found.");
    } else {
        println!(
            "{:<36} {:<20} {:<36} {:<10} {:<6}",
            "THREAD ID", "TITLE", "PARENT NODE ID", "STATUS", "MERGED"
        );
        for t in threads {
            let display_title = t.custom_name.as_deref().unwrap_or(&t.title);
            println!(
                "{:<36} {:<20} {:<36} {:<10} {:<6}",
                t.thread_id, display_title, t.parent_node_id, t.status, t.merged
            );
        }
    }

    Ok(())
}

pub async fn handle_threads(
    args: &ThreadsArgs,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    handle_threads_with(args, &HeadlessDeps::from_env()).await
}

pub async fn collect_status_output_with(args: &StatusArgs, deps: &HeadlessDeps) -> StatusOutput {
    let state_dir = deps.state_dir.clone();
    let db_path = args
        .db
        .clone()
        .unwrap_or_else(|| deps.default_db_path.clone());
    let socket_path = args
        .socket
        .clone()
        .unwrap_or_else(|| deps.default_socket_path.clone());

    let cwd_for_env = deps.cwd.clone();
    let workspace_mode = tokio::task::spawn_blocking(move || {
        format!(
            "{:?}",
            grein_workspace::environment::detect_environment(&cwd_for_env)
        )
    })
    .await
    .unwrap_or_else(|err| {
        tracing::warn!(error = %err, "detect_environment task failed");
        "Unknown".to_string()
    });

    let explicit_socket = args.socket.is_some();
    let explicit_db = args.db.is_some();
    let daemon_client = match connect_live_daemon(&socket_path).await {
        Ok(client) => client,
        Err(err) => {
            tracing::warn!(
                socket = %socket_path.display(),
                error = %err,
                "failed to connect to daemon socket"
            );
            None
        }
    };
    let socket_reachable = daemon_client.is_some();
    let use_daemon_socket =
        !explicit_db || args.db.as_deref() == Some(deps.default_db_path.as_path());

    let thread_count = if use_daemon_socket {
        if let Some(client) = daemon_client.as_ref() {
            match query_client_threads(client).await {
                Ok(threads) => Some(threads.len()),
                Err(err) => {
                    tracing::warn!(
                        socket = %socket_path.display(),
                        error = %err,
                        "failed to query thread count via live daemon socket; falling back to read-only db"
                    );
                    None
                }
            }
        } else {
            None
        }
    } else {
        None
    };

    let skip_default_db_fallback = explicit_socket && !explicit_db;
    let db_exists = if thread_count.is_none() && !skip_default_db_fallback {
        tokio::fs::try_exists(&db_path).await.unwrap_or(false)
    } else {
        false
    };
    let thread_count = match thread_count {
        Some(count) => count,
        None if !skip_default_db_fallback && db_exists => {
            let reader = Arc::clone(&deps.list_threads_read_only);
            let db_for_task = db_path.clone();
            match tokio::task::spawn_blocking(move || (reader)(&db_for_task)).await {
                Ok(Ok(threads)) => threads.len(),
                Ok(Err(err)) => {
                    tracing::warn!(path = %db_path.display(), error = %err, "failed to read threads from session.db");
                    0
                }
                Err(err) => {
                    tracing::warn!(path = %db_path.display(), error = %err, "read-only db task failed");
                    0
                }
            }
        }
        None => 0,
    };

    StatusOutput {
        workspace_mode,
        state_dir,
        db_path,
        socket_path,
        socket_reachable,
        thread_count,
    }
}

pub async fn collect_status_output(args: &StatusArgs) -> StatusOutput {
    collect_status_output_with(args, &HeadlessDeps::from_env()).await
}

pub async fn handle_status_with(
    args: &StatusArgs,
    deps: &HeadlessDeps,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let status = collect_status_output_with(args, deps).await;

    if args.json {
        let json = serde_json::to_string_pretty(&status)?;
        println!("{json}");
    } else {
        println!("Workspace Mode:    {}", status.workspace_mode);
        println!("State Directory:   {}", status.state_dir.display());
        println!("Database Path:     {}", status.db_path.display());
        println!("Socket Path:       {}", status.socket_path.display());
        println!("Socket Reachable:  {}", status.socket_reachable);
        println!("Thread Count:      {}", status.thread_count);
    }

    Ok(())
}

pub async fn handle_status(
    args: &StatusArgs,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    handle_status_with(args, &HeadlessDeps::from_env()).await
}

pub async fn handle_agents_with(
    args: &AgentsArgs,
    deps: &HeadlessDeps,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let resolved = (deps.resolve_agents)(args.config.as_deref())
        .map_err(|e| io::Error::other(format!("{e:?}")))?;

    let agents: Vec<AgentOutput> = resolved
        .into_iter()
        .map(|a| AgentOutput {
            kind: match a.kind {
                AcpAgentKind::Agy => "agy".to_string(),
                AcpAgentKind::Claude => "claude".to_string(),
                AcpAgentKind::Custom => "custom".to_string(),
            },
            executable_path: a.executable_path,
        })
        .collect();

    if args.json {
        let json = serde_json::to_string_pretty(&agents)?;
        println!("{json}");
    } else if agents.is_empty() {
        println!("No ACP agents found.");
    } else {
        println!("{:<12} {:<}", "KIND", "EXECUTABLE");
        for a in agents {
            println!("{:<12} {:<}", a.kind, a.executable_path.display());
        }
    }

    Ok(())
}

pub async fn handle_agents(
    args: &AgentsArgs,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    handle_agents_with(args, &HeadlessDeps::from_env()).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{InProcessEngine, ThreadUseCasePort};

    #[tokio::test]
    async fn test_headless_threads_and_status_reflect_hydrated_sqlite_state() {
        let temp = tempfile::tempdir().expect("tempdir");
        let db_path = temp.path().join("session.db");
        let socket_path = temp.path().join("daemon.sock");

        let engine = InProcessEngine::open_with_config(&db_path, temp.path().to_path_buf(), None)
            .expect("open");
        let main = engine.ensure_main_thread().await.expect("main");
        engine
            .fork_thread_with_title(Some(&main.thread_id), Some("topic-a"))
            .await
            .expect("fork");
        drop(engine);

        let threads_out = collect_threads_output(&ThreadsArgs {
            json: true,
            db: Some(db_path.clone()),
        })
        .await
        .expect("collect_threads_output");
        assert_eq!(threads_out.len(), 3);
        assert_eq!(threads_out[1].thread_id, main.thread_id);
        assert_eq!(threads_out[1].title, "Main");
        assert_eq!(threads_out[1].custom_name, None);
        assert_eq!(threads_out[1].status, "idle");
        assert!(!threads_out[1].merged);
        assert_eq!(threads_out[2].custom_name.as_deref(), Some("topic-a"));
        assert_eq!(threads_out[2].title, "Branch 2");

        let status_out = collect_status_output(&StatusArgs {
            json: true,
            socket: Some(socket_path.clone()),
            db: Some(db_path.clone()),
        })
        .await;
        assert_eq!(status_out.thread_count, 3);

        handle_threads(&ThreadsArgs {
            json: true,
            db: Some(db_path.clone()),
        })
        .await
        .expect("handle_threads");

        handle_status(&StatusArgs {
            json: true,
            socket: Some(socket_path.clone()),
            db: Some(db_path.clone()),
        })
        .await
        .expect("handle_status");
    }

    #[tokio::test]
    async fn test_headless_read_only_does_not_reset_inflight_threads_or_races() {
        use grein_core::model::{RaceId, ThreadId, ThreadStatus};
        use grein_core::port::dto::{RaceSnapshot, RaceStatus};

        let temp = tempfile::tempdir().expect("tempdir");
        let db_path = temp.path().join("live.db");
        let socket_path = temp.path().join("missing.sock");

        let engine = InProcessEngine::open_with_config(&db_path, temp.path().to_path_buf(), None)
            .expect("open");
        let main = engine.ensure_main_thread().await.expect("main");
        drop(engine);

        let tid: ThreadId = crate::engine::parse_typed_id(&main.thread_id).expect("tid");
        let node_id: grein_core::model::NodeId =
            crate::engine::parse_typed_id(&main.active_leaf_id).expect("leaf");
        let storage = SqliteStorage::open(&db_path).expect("open rw");
        storage
            .update_thread_status(tid.0, ThreadStatus::Streaming)
            .expect("set streaming");
        let race_id = RaceId::new_v7();
        storage
            .upsert_race(&RaceSnapshot {
                id: race_id,
                parent_thread_id: tid,
                fork_node_id: node_id,
                prompt: "live race".to_string(),
                workspace_root: temp.path().to_string_lossy().into_owned(),
                base_cwd: temp.path().to_string_lossy().into_owned(),
                base_ref: None,
                base_branch: None,
                base_dirty: false,
                status: RaceStatus::Running,
                winner_thread_id: None,
                resolution_mode: None,
                created_at_ms: 1_000,
                resolved_at_ms: None,
                racers: Vec::new(),
            })
            .expect("upsert race");
        drop(storage);

        let threads = collect_threads_output(&ThreadsArgs {
            json: true,
            db: Some(db_path.clone()),
        })
        .await
        .expect("threads");
        assert_eq!(
            threads
                .iter()
                .find(|t| t.thread_id == main.thread_id)
                .map(|t| t.status.as_str()),
            Some("streaming")
        );

        let status = collect_status_output(&StatusArgs {
            json: true,
            socket: Some(socket_path),
            db: Some(db_path.clone()),
        })
        .await;
        assert_eq!(status.thread_count, 2);

        let verify = SqliteStorage::open_read_only(&db_path).expect("open ro");
        assert_eq!(
            verify
                .get_thread(tid.0)
                .expect("get thread")
                .expect("exists")
                .status,
            ThreadStatus::Streaming
        );
        assert_eq!(
            verify
                .get_race(&race_id)
                .expect("get race")
                .expect("exists")
                .status,
            RaceStatus::Running
        );
    }

    #[tokio::test]
    async fn test_headless_routes_through_live_daemon_socket_when_reachable() {
        let temp = tempfile::tempdir().expect("tempdir");
        let sock = temp.path().join("daemon.sock");
        let missing_db = temp.path().join("absent.db");

        let engine = Arc::new(InProcessEngine::in_memory().expect("in_memory"));
        let main = engine.ensure_main_thread().await.expect("main");
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        let sock_clone = sock.clone();
        let eng_clone = Arc::clone(&engine);
        let server = tokio::spawn(async move {
            crate::daemon::run_daemon_with_engine_until(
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
            if crate::daemon_ctl::is_live_non_symlink_socket_async(&sock).await {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }

        let mut deps = HeadlessDeps::from_env();
        deps.cwd = temp.path().to_path_buf();
        deps.default_db_path = missing_db;
        deps.default_socket_path = sock.clone();

        let threads = collect_threads_output_with(
            &ThreadsArgs {
                json: true,
                db: None,
            },
            &deps,
        )
        .await
        .expect("threads via daemon socket");
        assert_eq!(threads.len(), 2);
        assert!(threads.iter().any(|t| t.thread_id == main.thread_id));

        let status = collect_status_output_with(
            &StatusArgs {
                json: true,
                socket: None,
                db: None,
            },
            &deps,
        )
        .await;
        assert!(status.socket_reachable);
        assert_eq!(status.thread_count, 2);

        let _ = tx.send(());
        server.await.expect("join").expect("clean exit");
    }

    #[tokio::test]
    async fn test_collect_status_output_with_uses_decoupled_deps_paths() {
        let temp = tempfile::tempdir().expect("tempdir");
        let state_dir = temp.path().join("xdg-state/workspaces/ws-0123");
        let default_db_path = state_dir.join("session.db");
        let default_socket_path = temp.path().join("xdg-runtime/0123.sock");

        let mut deps = HeadlessDeps::from_env();
        deps.cwd = temp.path().to_path_buf();
        deps.state_dir = state_dir.clone();
        deps.default_db_path = default_db_path.clone();
        deps.default_socket_path = default_socket_path.clone();

        let status = collect_status_output_with(
            &StatusArgs {
                json: true,
                socket: None,
                db: None,
            },
            &deps,
        )
        .await;
        assert_eq!(status.state_dir, state_dir);
        assert_eq!(status.db_path, default_db_path);
        assert_eq!(status.socket_path, default_socket_path);
    }

    #[test]
    fn test_headless_deps_from_env_uses_global_default_paths() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _xdg = crate::test_env::isolate_xdg_blocking(temp.path());

        let deps = HeadlessDeps::from_env();
        assert_eq!(deps.state_dir, grein_core::paths::global_state_dir());
        assert_eq!(
            deps.default_db_path,
            grein_core::paths::global_session_db_path()
        );
        assert_eq!(
            deps.default_socket_path,
            grein_core::paths::global_daemon_socket_path()
        );
    }

    #[tokio::test]
    async fn test_headless_threads_returns_rpc_error_when_daemon_rpc_fails_and_no_db_exists() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        use tokio::net::UnixListener;

        let temp = tempfile::tempdir().expect("tempdir");
        let sock = temp.path().join("err.sock");
        let missing_db = temp.path().join("absent.db");
        let listener = UnixListener::bind(&sock).expect("bind err socket");

        let server = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let (read, mut write) = stream.into_split();
                    let mut reader = BufReader::new(read);
                    let mut line = String::new();
                    if reader.read_line(&mut line).await.unwrap_or(0) == 0 {
                        return;
                    }
                    let resp = r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32000,"message":"simulated rpc failure"}}"#;
                    let _ = write.write_all(format!("{resp}\n").as_bytes()).await;
                    let _ = write.flush().await;
                });
            }
        });

        let mut deps = HeadlessDeps::from_env();
        deps.cwd = temp.path().to_path_buf();
        deps.default_db_path = missing_db;
        deps.default_socket_path = sock;

        let err = collect_threads_output_with(
            &ThreadsArgs {
                json: true,
                db: None,
            },
            &deps,
        )
        .await
        .expect_err("RPC error must be surfaced when no db exists");
        assert!(
            err.to_string().contains("simulated rpc failure"),
            "unexpected error: {err}"
        );
        server.abort();
    }

    #[tokio::test]
    async fn test_headless_status_explicit_socket_failure_skips_default_db_fallback() {
        let temp = tempfile::tempdir().expect("tempdir");
        let default_db = temp.path().join("default.db");
        let missing_sock = temp.path().join("missing.sock");

        let engine =
            InProcessEngine::open_with_config(&default_db, temp.path().to_path_buf(), None)
                .expect("open");
        engine.ensure_main_thread().await.expect("main");
        drop(engine);

        let mut deps = HeadlessDeps::from_env();
        deps.cwd = temp.path().to_path_buf();
        deps.default_db_path = default_db;
        deps.default_socket_path = temp.path().join("unused.sock");

        let status = collect_status_output_with(
            &StatusArgs {
                json: true,
                socket: Some(missing_sock),
                db: None,
            },
            &deps,
        )
        .await;
        assert!(!status.socket_reachable);
        assert_eq!(status.thread_count, 0);
    }
}
