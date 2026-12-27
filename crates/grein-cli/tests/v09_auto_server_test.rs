use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use assert_cmd::prelude::*;
use grein_cli::bootstrap::{engine_deps_for_storage, in_memory_engine, open_engine_with_config};
use grein_cli::daemon::run_daemon_with_engine;
use grein_cli::engine::{
    dispatch_json_rpc, AgentTurnPort, EngineError, EngineEventPort, GreinEngine, InProcessEngine,
    ThreadUseCasePort, UnixSocketEngineClient,
};
use grein_core::port::dto::EngineStreamEvent;
use grein_core::storage::sqlite::SqliteStorage;
use predicates::prelude::*;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::time::timeout;

fn grein_cmd() -> Command {
    if let Ok(bin) = std::env::var("CARGO_BIN_EXE_grein") {
        Command::new(bin)
    } else {
        Command::new(env!("CARGO_BIN_EXE_grein"))
    }
}

fn configure_isolated_xdg_env(cmd: &mut Command, root: &Path) {
    let xdg_root = root.join("xdg");
    let state_dir = xdg_root.join("state");
    let runtime_dir = xdg_root.join("run");
    let data_dir = xdg_root.join("data");
    let cache_dir = xdg_root.join("cache");
    let config_home = xdg_root.join("config");
    let home_dir = xdg_root.join("home");
    let config_db = xdg_root.join("prefs.db");

    cmd.env("GREIN_STATE_DIR", &state_dir)
        .env("GREIN_RUNTIME_DIR", &runtime_dir)
        .env("GREIN_DATA_DIR", &data_dir)
        .env("GREIN_CACHE_DIR", &cache_dir)
        .env("GREIN_CONFIG_DB", &config_db)
        .env("XDG_STATE_HOME", &state_dir)
        .env("XDG_RUNTIME_DIR", &runtime_dir)
        .env("XDG_DATA_HOME", &data_dir)
        .env("XDG_CACHE_HOME", &cache_dir)
        .env("XDG_CONFIG_HOME", &config_home)
        .env("HOME", &home_dir);
}

async fn wait_for_socket_ready(socket_path: &Path) {
    for _ in 0..100 {
        if socket_path.exists() && UnixStream::connect(socket_path).await.is_ok() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    panic!("socket {} never became ready", socket_path.display());
}

struct TestDaemonHandle {
    shutdown_tx: Option<tokio::sync::oneshot::Sender<()>>,
    join: tokio::task::JoinHandle<()>,
    socket_path: PathBuf,
}

impl TestDaemonHandle {
    async fn stop(mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        let _ = self.join.await;
        let _ = std::fs::remove_file(&self.socket_path);
    }
}

async fn spawn_restartable_daemon(
    socket_path: PathBuf,
    engine: Arc<dyn GreinEngine>,
) -> TestDaemonHandle {
    let _ = std::fs::remove_file(&socket_path);
    let listener = UnixListener::bind(&socket_path).expect("bind test daemon");
    let (shutdown_tx, mut shutdown_rx) = tokio::sync::oneshot::channel::<()>();
    let join = tokio::spawn(async move {
        let mut conns = Vec::new();
        loop {
            tokio::select! {
                _ = &mut shutdown_rx => break,
                accepted = listener.accept() => {
                    let Ok((stream, _)) = accepted else { break; };
                    let eng = Arc::clone(&engine);
                    let handle = tokio::spawn(async move {
                        let (read, mut writer) = stream.into_split();
                        let mut lines = BufReader::new(read).lines();
                        while let Ok(Some(line)) = lines.next_line().await {
                            let trimmed = line.trim();
                            if trimmed.is_empty() { continue; }
                            let req: Value = serde_json::from_str(trimmed).unwrap_or(Value::Null);
                            if req.get("method").and_then(Value::as_str) == Some("session.subscribe_events") {
                                let id = req.get("id").cloned().unwrap_or(Value::Null);
                                if let Ok(Some(mut rx)) = eng.subscribe_events().await {
                                    let ack = json!({"jsonrpc":"2.0","id":id,"result":{"subscribed":true}});
                                    if writer.write_all(format!("{ack}\n").as_bytes()).await.is_err()
                                        || writer.flush().await.is_err()
                                    {
                                        break;
                                    }
                                    while let Some(ev) = rx.recv().await {
                                        if let Ok(enc) = serde_json::to_string(&ev) {
                                            if writer.write_all(format!("{enc}\n").as_bytes()).await.is_err()
                                                || writer.flush().await.is_err()
                                            {
                                                break;
                                            }
                                        }
                                    }
                                }
                                break;
                            }
                            let resp = format!("{}\n", dispatch_json_rpc(eng.as_ref(), trimmed).await);
                            if writer.write_all(resp.as_bytes()).await.is_err()
                                || writer.flush().await.is_err()
                            {
                                break;
                            }
                        }
                    });
                    conns.push(handle);
                }
            }
        }
        for h in conns {
            h.abort();
        }
    });
    wait_for_socket_ready(&socket_path).await;
    TestDaemonHandle {
        shutdown_tx: Some(shutdown_tx),
        join,
        socket_path,
    }
}

fn init_git_repo(dir: &Path) {
    std::fs::create_dir_all(dir).expect("mkdir repo");
    for args in [
        vec!["init"],
        vec!["config", "user.name", "Grein Test"],
        vec!["config", "user.email", "test@grein.dev"],
    ] {
        let status = Command::new("git")
            .args(&args)
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .status()
            .expect("run git setup");
        assert!(status.success(), "git setup failed: {args:?}");
    }
    std::fs::write(dir.join("README.md"), "hello\n").expect("write README");
    for args in [vec!["add", "."], vec!["commit", "-m", "init"]] {
        let status = Command::new("git")
            .args(&args)
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .status()
            .expect("run git commit");
        assert!(status.success(), "git commit failed: {args:?}");
    }
}

#[tokio::test]
async fn test_session_ping_returns_server_info_and_stable_started_at() {
    let temp = tempfile::tempdir().expect("tempdir");
    let engine = Arc::new(in_memory_engine().expect("in-memory engine"));

    let req = json!({"jsonrpc": "2.0", "id": 1, "method": "session.ping", "params": {}});
    let raw1 = dispatch_json_rpc(engine.as_ref(), &req.to_string()).await;
    let val1: Value = serde_json::from_str(&raw1).expect("valid json");
    assert_eq!(val1["result"]["pong"], true);
    assert_eq!(val1["result"]["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(val1["result"]["protocol_version"], 1);
    assert_eq!(val1["result"]["pid"], std::process::id());
    let started_at_1 = val1["result"]["started_at"]
        .as_str()
        .expect("started_at string")
        .to_string();
    assert!(!started_at_1.is_empty());
    assert!(started_at_1.contains('T') && started_at_1.ends_with('Z'));

    let sock_path = temp.path().join("ping_info.sock");
    let sock_clone = sock_path.clone();
    let engine_clone = Arc::clone(&engine);
    let server = tokio::spawn(async move {
        let _ = run_daemon_with_engine(sock_clone, engine_clone).await;
    });
    wait_for_socket_ready(&sock_path).await;

    let client = UnixSocketEngineClient::connect(&sock_path)
        .await
        .expect("connect");
    let info = client.fetch_server_info().await.expect("fetch_server_info");
    assert_eq!(info.version, env!("CARGO_PKG_VERSION"));
    assert_eq!(info.protocol_version, 1);
    assert_eq!(info.pid, std::process::id());
    assert_eq!(info.started_at, started_at_1);

    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn test_session_focus_workspace_across_repos_subdirs_and_validation() {
    let temp = tempfile::tempdir().expect("tempdir");
    let repo_a = temp.path().join("repo_a");
    init_git_repo(&repo_a);
    let sub_a = repo_a.join("crates/nested");
    std::fs::create_dir_all(&sub_a).expect("mkdir sub_a");

    let repo_b = temp.path().join("plain_b");
    std::fs::create_dir_all(&repo_b).expect("mkdir repo_b");

    let storage = Arc::new(SqliteStorage::in_memory().expect("sqlite"));
    let deps = engine_deps_for_storage(storage, repo_a.clone(), None);
    let engine = Arc::new(InProcessEngine::with_dependencies(deps).expect("engine"));

    let sock_path = temp.path().join("focus.sock");
    let sock_clone = sock_path.clone();
    let engine_clone = Arc::clone(&engine);
    let server = tokio::spawn(async move {
        let _ = run_daemon_with_engine(sock_clone, engine_clone).await;
    });
    wait_for_socket_ready(&sock_path).await;

    let client = UnixSocketEngineClient::connect(&sock_path)
        .await
        .expect("connect");

    let tid_a1 = client.focus_workspace(&repo_a).await.expect("focus repo_a");
    let tid_a2 = client.focus_workspace(&sub_a).await.expect("focus sub_a");
    assert_eq!(tid_a1, tid_a2, "subdir must resolve to same root thread");

    let tid_b1 = client.focus_workspace(&repo_b).await.expect("focus repo_b");
    assert_ne!(
        tid_b1, tid_a1,
        "distinct workspace must create distinct root thread"
    );
    let tid_b2 = client
        .focus_workspace(&repo_b)
        .await
        .expect("focus repo_b again");
    assert_eq!(tid_b1, tid_b2, "repeated focus must reuse root thread");

    let threads = client.list_threads().await.expect("list_threads");
    assert_eq!(threads.len(), 4);

    let missing = temp.path().join("does_not_exist");
    assert!(client.focus_workspace(&missing).await.is_err());

    let missing_param_resp = dispatch_json_rpc(
        engine.as_ref(),
        &json!({"jsonrpc": "2.0", "id": 9, "method": "session.focus_workspace", "params": {}})
            .to_string(),
    )
    .await;
    let missing_param_val: Value = serde_json::from_str(&missing_param_resp).expect("json");
    assert_eq!(missing_param_val["error"]["code"], -32602);

    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn test_socket_client_shared_and_event_stream_auto_reconnect() {
    let temp = tempfile::tempdir().expect("tempdir");
    let db_path = temp.path().join("reconnect.db");
    let sock_path = temp.path().join("reconnect.sock");

    let engine1 = Arc::new(
        open_engine_with_config(&db_path, temp.path().to_path_buf(), None).expect("engine1"),
    );
    let daemon1 = spawn_restartable_daemon(
        sock_path.clone(),
        Arc::clone(&engine1) as Arc<dyn GreinEngine>,
    )
    .await;

    let client = UnixSocketEngineClient::connect(&sock_path)
        .await
        .expect("connect");
    let mut rx = client
        .subscribe_events()
        .await
        .expect("subscribe")
        .expect("receiver");

    let info1 = client.fetch_server_info().await.expect("info1");
    assert_eq!(info1.protocol_version, 1);
    let main = client.ensure_main_thread().await.expect("ensure main");

    // Simulate daemon shutdown / restart gap (aborts live sockets like OS process exit).
    daemon1.stop().await;

    let disconnected = timeout(Duration::from_secs(2), rx.recv())
        .await
        .expect("disconnect event timeout")
        .expect("disconnect event");
    assert!(
        matches!(disconnected, EngineStreamEvent::DaemonDisconnected { .. }),
        "expected DaemonDisconnected, got: {disconnected:?}"
    );

    tokio::time::sleep(Duration::from_millis(120)).await;

    let engine2 = Arc::new(
        open_engine_with_config(&db_path, temp.path().to_path_buf(), None).expect("engine2"),
    );
    let daemon2 = spawn_restartable_daemon(
        sock_path.clone(),
        Arc::clone(&engine2) as Arc<dyn GreinEngine>,
    )
    .await;

    let reconnected = timeout(Duration::from_secs(3), rx.recv())
        .await
        .expect("reconnect event timeout")
        .expect("reconnect event");
    assert!(
        matches!(reconnected, EngineStreamEvent::DaemonReconnected),
        "expected DaemonReconnected, got: {reconnected:?}"
    );

    // Shared `self.io` must recover automatically without recreating `client`.
    let info2 = client
        .fetch_server_info()
        .await
        .expect("fetch_server_info after reconnect");
    assert_eq!(info2.protocol_version, 1);
    let threads = client
        .list_threads()
        .await
        .expect("list_threads after reconnect");
    assert_eq!(threads.len(), 2);
    assert_eq!(threads[1].thread_id, main.thread_id);

    // Confirm live events continue flowing over the reconnected stream.
    let forked = client
        .fork_thread_with_title(Some(&main.thread_id), Some("AfterReconnect"))
        .await
        .expect("fork after reconnect");
    let mut saw_fork = false;
    for _ in 0..8 {
        if let Ok(Some(ev)) = timeout(Duration::from_millis(300), rx.recv()).await {
            if matches!(ev, EngineStreamEvent::ThreadCreated { ref thread } if thread.id == forked.thread_id)
            {
                saw_fork = true;
                break;
            }
        } else {
            break;
        }
    }
    assert!(saw_fork, "expected ThreadCreated event after reconnect");

    drop(rx);
    daemon2.stop().await;
}

#[tokio::test]
async fn test_shared_call_does_not_reexecute_non_idempotent_send_turn_on_post_write_eof() {
    let temp = tempfile::tempdir().expect("tempdir");
    let sock_path = temp.path().join("no_dup_turn.sock");
    let listener = UnixListener::bind(&sock_path).expect("bind");
    let send_turn_count = Arc::new(AtomicUsize::new(0));
    let count_srv = Arc::clone(&send_turn_count);

    let server = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let count = Arc::clone(&count_srv);
            tokio::spawn(async move {
                let (read, mut write) = stream.into_split();
                let mut lines = BufReader::new(read).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let req: Value = serde_json::from_str(&line).expect("json");
                    let id = req.get("id").cloned().unwrap_or(Value::Null);
                    let method = req.get("method").and_then(Value::as_str).unwrap_or("");
                    if method == "session.send_turn" {
                        count.fetch_add(1, Ordering::SeqCst);
                        // Drop connection after request was already received (post-write EOF).
                        break;
                    }
                    if method == "session.ping" {
                        let resp = json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "pong": true,
                                "version": env!("CARGO_PKG_VERSION"),
                                "protocol_version": 1u32,
                                "pid": std::process::id(),
                                "started_at": "2026-12-04T00:00:00Z"
                            }
                        });
                        if write
                            .write_all(format!("{resp}\n").as_bytes())
                            .await
                            .is_err()
                            || write.flush().await.is_err()
                        {
                            break;
                        }
                    }
                }
            });
        }
    });

    let client = UnixSocketEngineClient::connect(&sock_path)
        .await
        .expect("connect");

    let err = client
        .send_turn("do not duplicate")
        .await
        .expect_err("post-write EOF on send_turn must fail without retrying");
    assert!(matches!(err, EngineError::Transport(_)));
    assert_eq!(
        send_turn_count.load(Ordering::SeqCst),
        1,
        "non-idempotent send_turn must not be re-executed after post-write EOF"
    );

    // Broken SocketIo must have been cleared so the very next call reconnects cleanly.
    let info = client
        .fetch_server_info()
        .await
        .expect("subsequent call after broken SocketIo must recover");
    assert_eq!(info.protocol_version, 1);

    server.abort();
    let _ = server.await;
}

#[test]
fn test_cli_menu_and_sandbox_help_smoke() {
    let temp = tempfile::tempdir().expect("tempdir");

    let mut sandbox_help = grein_cmd();
    configure_isolated_xdg_env(&mut sandbox_help, temp.path());
    sandbox_help.args(["--sandbox", "--help"]);
    sandbox_help
        .assert()
        .success()
        .stdout(predicate::str::contains("--sandbox"));

    let mut menu_help = grein_cmd();
    configure_isolated_xdg_env(&mut menu_help, temp.path());
    menu_help.args(["--menu", "--help"]);
    menu_help
        .assert()
        .success()
        .stdout(predicate::str::contains("--menu"));
}

#[tokio::test]
async fn test_terminal_mode_initial_cwd_and_focus_workspace_kind_over_socket() {
    use grein_cli::bootstrap::adapter::{EngineClientPort, InitialSessionMode};
    use grein_cli::engine::ThreadUseCasePort;
    use grein_core::model::ThreadKind;
    use grein_tui::engine_port::TuiEnginePort;

    let temp = tempfile::tempdir().expect("tempdir");
    let repo_a = temp.path().join("daemon_repo_a");
    let repo_b = temp.path().join("client_repo_b");
    init_git_repo(&repo_a);
    init_git_repo(&repo_b);
    let canon_a = std::fs::canonicalize(&repo_a).expect("canon_a");
    let canon_b = std::fs::canonicalize(&repo_b).expect("canon_b");

    let storage = Arc::new(SqliteStorage::in_memory().expect("sqlite"));
    let deps = engine_deps_for_storage(storage, canon_a.clone(), None);
    let engine = Arc::new(InProcessEngine::with_dependencies(deps).expect("engine"));

    let sock_path = temp.path().join("term_cwd.sock");
    let daemon = spawn_restartable_daemon(
        sock_path.clone(),
        Arc::clone(&engine) as Arc<dyn GreinEngine>,
    )
    .await;

    let client = Arc::new(
        UnixSocketEngineClient::connect(&sock_path)
            .await
            .expect("connect"),
    );
    let prefs = Arc::new(grein_core::UserPrefsStore::in_memory().expect("prefs"));
    let port = EngineClientPort::new_with_mode_and_prefs(
        Arc::clone(&client),
        InitialSessionMode::Terminal,
        prefs,
    )
    .with_initial_cwd(Some(canon_b.to_string_lossy().into_owned()));

    let hydrated = port.hydrate_session().await.expect("hydrate terminal");
    assert_eq!(hydrated.threads.len(), 2);
    let meta = client.thread_metadata().await.expect("meta");
    assert_eq!(meta.len(), 2);
    assert_eq!(meta[0].kind, ThreadKind::Group);
    assert_eq!(meta[1].kind, ThreadKind::Terminal);
    assert_eq!(meta[1].cwd.as_deref(), canon_b.to_str());
    assert_eq!(meta[1].workspace_root.as_deref(), canon_b.to_str());

    // Default focus_workspace must return existing Terminal root without injecting an Agent root.
    let focused_b = client
        .focus_workspace(&canon_b)
        .await
        .expect("focus repo_b");
    assert_eq!(focused_b.0.to_string(), hydrated.active_thread_id);
    assert_eq!(client.list_threads().await.expect("threads").len(), 2);

    // focus_workspace with kind=terminal on repo_a creates a Terminal root in repo_a.
    let focused_a_term = client
        .focus_or_create_workspace_for_mode(&canon_a, ThreadKind::Terminal)
        .await
        .expect("focus repo_a terminal");
    let meta_after_a = client.thread_metadata().await.expect("meta_after_a");
    let row_a = meta_after_a
        .iter()
        .find(|m| m.thread_id == focused_a_term.0.to_string())
        .expect("row_a");
    assert_eq!(row_a.kind, ThreadKind::Terminal);
    assert_eq!(row_a.workspace_root.as_deref(), canon_a.to_str());

    // focus_workspace with kind=agent on repo_b creates an Agent root when requested explicitly.
    let focused_b_agent = client
        .focus_or_create_workspace_for_mode(&canon_b, ThreadKind::Agent)
        .await
        .expect("focus repo_b agent");
    assert_ne!(focused_b_agent, focused_b);
    let meta_after_b = client.thread_metadata().await.expect("meta_after_b");
    let row_b = meta_after_b
        .iter()
        .find(|m| m.thread_id == focused_b_agent.0.to_string())
        .expect("row_b");
    assert_eq!(row_b.kind, ThreadKind::Agent);
    assert_eq!(row_b.workspace_root.as_deref(), canon_b.to_str());

    daemon.stop().await;
}
