use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::time::timeout;

use crate::daemon::{
    resolve_db_path, resolve_socket_path, resolve_state_dir, resolve_workspace_anchor,
    run_daemon_with_engine, run_daemon_with_engine_until,
};
use crate::engine::{
    AgentSessionPort, AgentTurnPort, EngineEventPort, ProfileUseCasePort, ServerInfoPort,
    ThreadUseCasePort, UnixSocketEngineClient,
};
use serde_json::Value;

async fn wait_for_socket_ready(socket_path: &Path) {
    for _ in 0..50 {
        if socket_path.exists() && UnixStream::connect(socket_path).await.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[test]
fn test_resolve_workspace_anchor_and_xdg_paths_match_across_root_subdir_and_worktree() {
    let temp = tempfile::tempdir().expect("tempdir");
    let _xdg = crate::test_env::isolate_xdg_blocking(temp.path());
    let plain = temp.path().join("plain");
    std::fs::create_dir_all(&plain).expect("mkdir plain");
    assert_eq!(
        resolve_workspace_anchor(&plain),
        std::fs::canonicalize(&plain).unwrap()
    );

    let repo = temp.path().join("repo");
    std::fs::create_dir_all(&repo).expect("mkdir repo");
    let git_run = |dir: &Path, args: &[&str]| {
        let status = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .status()
            .expect("git");
        assert!(status.success(), "git failed: {args:?}");
    };
    git_run(&repo, &["init"]);
    git_run(&repo, &["config", "user.name", "Grein Test"]);
    git_run(&repo, &["config", "user.email", "test@grein.dev"]);
    std::fs::write(repo.join("README.md"), "base\n").expect("write");
    git_run(&repo, &["add", "."]);
    git_run(&repo, &["commit", "-m", "init"]);

    let canonical_repo = std::fs::canonicalize(&repo).expect("canonical repo");
    let subdir = canonical_repo.join("crates/nested");
    std::fs::create_dir_all(&subdir).expect("mkdir subdir");
    let linked_wt = temp.path().join("linked-wt");
    git_run(
        &canonical_repo,
        &[
            "worktree",
            "add",
            "-b",
            "feat/anchor-check",
            &linked_wt.to_string_lossy(),
        ],
    );

    assert_eq!(resolve_workspace_anchor(&canonical_repo), canonical_repo);
    assert_eq!(resolve_workspace_anchor(&subdir), canonical_repo);
    assert_eq!(resolve_workspace_anchor(&linked_wt), canonical_repo);

    let expected_key = grein_core::paths::WorkspaceKey::from_anchor(&canonical_repo);
    for probe in [&canonical_repo, &subdir, &linked_wt] {
        let state_dir = resolve_state_dir(probe);
        assert_eq!(
            state_dir.file_name().and_then(|n| n.to_str()),
            Some(expected_key.dir_name().as_str())
        );
        assert_eq!(
            state_dir
                .parent()
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str()),
            Some("workspaces")
        );

        let db_path = resolve_db_path(probe);
        assert_eq!(
            db_path.file_name().and_then(|n| n.to_str()),
            Some("session.db")
        );
        assert_eq!(
            db_path
                .parent()
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str()),
            Some(expected_key.dir_name().as_str())
        );

        let sock_path = resolve_socket_path(probe);
        assert_eq!(
            sock_path.file_name().and_then(|n| n.to_str()),
            Some(format!("{}.sock", expected_key.hash).as_str())
        );
    }
}

#[test]
fn test_resolve_socket_path_stays_under_104_bytes_for_deep_repo() {
    let temp = tempfile::tempdir().expect("tempdir");
    let _xdg = crate::test_env::isolate_xdg_blocking(temp.path());
    let deep = temp
        .path()
        .join("very-long-segment-alpha-0123456789")
        .join("very-long-segment-bravo-0123456789")
        .join("very-long-segment-charlie-0123456789")
        .join("very-long-segment-delta-0123456789");
    std::fs::create_dir_all(&deep).expect("mkdir deep");
    assert!(deep.to_string_lossy().len() > 120);

    let sock = resolve_socket_path(&deep);
    assert!(
        sock.to_string_lossy().len() < 104,
        "socket path {} exceeds 104 bytes ({})",
        sock.display(),
        sock.to_string_lossy().len()
    );
}

#[test]
fn test_resolve_workspace_anchor_resolves_shadow_workspace_to_primary_root() {
    let temp = tempfile::tempdir().expect("tempdir");
    let _xdg = crate::test_env::isolate_xdg_blocking(temp.path());
    let primary = temp.path().join("primary");
    std::fs::create_dir_all(primary.join("crates/nested")).expect("mkdir primary");
    std::fs::write(primary.join("README.md"), "primary\n").expect("write README");
    let canonical_primary = std::fs::canonicalize(&primary).expect("canonical primary");

    let shadow_base = temp.path().join("shadow_base");
    let snap =
        grein_workspace::shadow::ShadowSnapshot::create_in_base(&primary, &shadow_base, "thread-1")
            .expect("create shadow");
    let shadow_subpath = snap.shadow_path().join("crates/nested");

    assert_eq!(
        resolve_workspace_anchor(snap.shadow_path()),
        canonical_primary
    );
    assert_eq!(resolve_workspace_anchor(&shadow_subpath), canonical_primary);
    assert_eq!(
        resolve_db_path(&shadow_subpath),
        resolve_db_path(&canonical_primary)
    );
    assert_eq!(
        resolve_socket_path(&shadow_subpath),
        resolve_socket_path(&canonical_primary)
    );
}

#[tokio::test]
async fn test_daemon_socket_cross_thread_rpcs_do_not_block_behind_in_flight_turn() {
    use crate::engine::{AcpBackendConfig, InProcessEngine};

    let temp = tempfile::tempdir().expect("tempdir");
    let marker = temp.path().join("prompt_started");
    let release = temp.path().join("release_slow");
    let script_path = temp.path().join("slow_turn_acp.sh");
    let script = r#"#!/bin/sh
sess_n=0
while IFS= read -r line; do
    rest=${line#*\"id\":}; id=${rest%%,*}; id=${id%%\}*}
    case "$line" in
        *'"method":"initialize"'*)
            printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1,"agentInfo":{"name":"slow","version":"1.0"},"authMethods":[],"agentCapabilities":{}}}\n' "$id"
            ;;
        *'"method":"session/new"'*)
            sess_n=$((sess_n + 1))
            printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"sess-slow-%s"}}\n' "$id" "$sess_n"
            ;;
        *'"method":"session/prompt"'*)
            s_rest=${line#*\"sessionId\":\"}; sid=${s_rest%%\"*}
            case "$line" in
                *'"slow prompt"'*)
                    : > "__MARKER__"
                    (
                        while [ ! -f "__RELEASE__" ]; do sleep 0.05; done
                        printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"%s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"done"}}}}\n' "$sid"
                        printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn"}}\n' "$id"
                    ) &
                    ;;
                *)
                    printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"%s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"fast done"}}}}\n' "$sid"
                    printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn"}}\n' "$id"
                    ;;
            esac
            ;;
    esac
done
wait
"#
    .replace("__MARKER__", &marker.to_string_lossy())
    .replace("__RELEASE__", &release.to_string_lossy());
    crate::test_env::write_executable_script(&script_path, &script);

    let socket_path = temp.path().join("dedicated_cross_thread.sock");
    let cfg = AcpBackendConfig {
        command: script_path.to_string_lossy().into_owned(),
        args: Vec::new(),
        auth_method: None,
        cwd: temp.path().to_path_buf(),
    };
    let engine = Arc::new(
        InProcessEngine::open_with_config(
            &temp.path().join("dedicated_cross_thread.db"),
            temp.path().to_path_buf(),
            Some(cfg),
        )
        .expect("open"),
    );
    let (sock_clone, engine_clone) = (socket_path.clone(), Arc::clone(&engine));
    let server = tokio::spawn(async move {
        let _ = run_daemon_with_engine(sock_clone, engine_clone).await;
    });
    wait_for_socket_ready(&socket_path).await;

    let client = Arc::new(
        UnixSocketEngineClient::connect(&socket_path)
            .await
            .expect("connect"),
    );
    let main = client.ensure_main_thread().await.expect("ensure main");
    let (turn_client, turn_tid) = (Arc::clone(&client), main.thread_id.clone());
    let turn_handle = tokio::spawn(async move {
        turn_client
            .send_turn_for_thread(&turn_tid, "slow prompt")
            .await
    });
    for _ in 0..500 {
        if marker.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(marker.exists(), "slow turn did not reach session/prompt");

    let rpc_timeout = Duration::from_secs(2);
    let threads = timeout(rpc_timeout, client.list_threads())
        .await
        .expect("list_threads must not block")
        .expect("list_threads");
    assert_eq!(threads.len(), 2);

    let opts = timeout(rpc_timeout, client.agent_options(&main.thread_id))
        .await
        .expect("agent_options must not block")
        .expect("agent_options");
    assert_eq!(opts.thread_id, main.thread_id);

    let transcript = timeout(rpc_timeout, client.get_thread_transcript(&main.thread_id))
        .await
        .expect("get_thread_transcript must not block")
        .expect("get_thread_transcript");
    assert!(transcript.len() <= 1);

    let idle_parent = timeout(
        rpc_timeout,
        client.fork_thread_with_provider(Some(&main.thread_id), Some("concurrent-branch"), None),
    )
    .await
    .expect("fork must not block")
    .expect("fork");
    let forked_child = timeout(
        rpc_timeout,
        client.fork_thread_with_provider(
            Some(&idle_parent.thread_id),
            Some("concurrent-child"),
            None,
        ),
    )
    .await
    .expect("child fork must not block")
    .expect("child fork");
    let merged = timeout(
        rpc_timeout,
        client.merge_thread_with_summary(
            &forked_child.thread_id,
            Some(&idle_parent.thread_id),
            Some("summary"),
        ),
    )
    .await
    .expect("merge into idle target must not HOL-block")
    .expect("merge");
    assert!(merged.merged);

    let cfg_err = timeout(
        rpc_timeout,
        client.set_agent_config(&main.thread_id, "", "val", false),
    )
    .await
    .expect("set_agent_config must not block");
    assert!(cfg_err.is_err());

    // Shared-IO RPCs (ping, agent_metadata) and concurrent turns on another thread must NOT HOL-block behind slow turn.
    timeout(rpc_timeout, client.ping())
        .await
        .expect("ping must not HOL-block behind in-flight turn")
        .expect("ping");
    let meta = timeout(rpc_timeout, client.agent_metadata())
        .await
        .expect("agent_metadata must not HOL-block behind in-flight turn")
        .expect("agent_metadata");
    assert!(!meta.is_empty());

    let fast_branch = timeout(
        rpc_timeout,
        client.fork_thread_with_provider(
            Some(&main.thread_id),
            Some("concurrent-turn-branch"),
            None,
        ),
    )
    .await
    .expect("fork 2")
    .expect("fork 2 ok");
    timeout(
        Duration::from_millis(800),
        client.send_turn_for_thread(&fast_branch.thread_id, "fast prompt"),
    )
    .await
    .expect("concurrent turn on another thread must not HOL-block behind slow turn")
    .expect("fast turn succeeds");

    assert!(
        !turn_handle.is_finished(),
        "slow turn must still be in flight"
    );
    std::fs::write(&release, "go").expect("release slow turn");
    turn_handle
        .await
        .expect("turn join")
        .expect("slow turn completes");
    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn test_run_daemon_with_engine_until_invokes_shutdown_hook_on_exit() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let temp = tempfile::tempdir().expect("tempdir");
    let socket_path = temp.path().join("shutdown_hook.sock");
    let engine = Arc::new(crate::engine::InProcessEngine::in_memory().expect("in-memory engine"));
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
    let shutdown_called = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&shutdown_called);

    let sock_clone = socket_path.clone();
    let pid_for_check = crate::daemon::pid_path_for_socket(&socket_path);
    let pid_existed_during_shutdown = Arc::new(AtomicBool::new(false));
    let pid_flag = Arc::clone(&pid_existed_during_shutdown);
    let handle = tokio::spawn(async move {
        run_daemon_with_engine_until(
            sock_clone,
            engine,
            async move {
                let _ = shutdown_rx.await;
            },
            move || async move {
                pid_flag.store(pid_for_check.exists(), Ordering::SeqCst);
                flag.store(true, Ordering::SeqCst);
            },
        )
        .await
    });

    wait_for_socket_ready(&socket_path).await;
    let _ = shutdown_tx.send(());
    handle.await.expect("join").expect("clean daemon exit");
    assert!(shutdown_called.load(Ordering::SeqCst));
    assert!(
        pid_existed_during_shutdown.load(Ordering::SeqCst),
        "pid file must remain until on_shutdown completes"
    );
    assert!(
        !crate::daemon::pid_path_for_socket(&socket_path).exists(),
        "pid file must be removed after on_shutdown completes"
    );
}

#[tokio::test]
async fn in_process_engine_shutdown_clears_tui_subscribers() {
    let engine = crate::engine::InProcessEngine::in_memory().expect("in-memory engine");
    let mut rx = engine.subscribe_tui_events();
    engine.shutdown().await;
    let closed = tokio::time::timeout(Duration::from_millis(200), rx.recv())
        .await
        .expect("recv must resolve immediately when subscribers are cleared");
    assert!(
        closed.is_none(),
        "tui subscriber channel must close on shutdown"
    );
}

#[tokio::test]
async fn test_daemon_subscribe_events_errors_before_sending_ack() {
    use crate::engine::{
        AgentTurnPort, AutocompleteContextPort, EngineError, EngineEvent, EngineEventPort,
        PermissionDecisionPayload, SessionSnapshot, ShellCommandResult, ShellUseCasePort,
        TerminalPtyUseCasePort, ThreadSummary, ThreadUseCasePort, TranscriptEntry,
        TurnDispatchResult, WorktreeUseCasePort,
    };
    use grein_core::port::dto::EngineStreamEvent;
    use tokio::sync::mpsc;

    struct SubMockEngine {
        fail: bool,
    }
    #[async_trait::async_trait]
    impl ThreadUseCasePort for SubMockEngine {
        async fn ensure_main_thread(&self) -> Result<ThreadSummary, EngineError> {
            unreachable!()
        }
        async fn fork_thread(&self, _: Option<&str>) -> Result<ThreadSummary, EngineError> {
            unreachable!()
        }
        async fn fork_thread_with_title(
            &self,
            _: Option<&str>,
            _: Option<&str>,
        ) -> Result<ThreadSummary, EngineError> {
            unreachable!()
        }
        async fn create_root_thread(&self, _: Option<&str>) -> Result<ThreadSummary, EngineError> {
            unreachable!()
        }
        async fn rename_thread(&self, _: &str, _: &str) -> Result<ThreadSummary, EngineError> {
            unreachable!()
        }
        async fn list_threads(&self) -> Result<Vec<ThreadSummary>, EngineError> {
            unreachable!()
        }
        async fn get_transcript(&self) -> Result<Vec<TranscriptEntry>, EngineError> {
            unreachable!()
        }
        async fn get_thread_transcript(
            &self,
            _: &str,
        ) -> Result<Vec<TranscriptEntry>, EngineError> {
            unreachable!()
        }
        async fn merge_thread(&self, _: &str) -> Result<ThreadSummary, EngineError> {
            unreachable!()
        }
        async fn merge_thread_with_summary(
            &self,
            _: &str,
            _: Option<&str>,
            _: Option<&str>,
        ) -> Result<ThreadSummary, EngineError> {
            unreachable!()
        }
        async fn snapshot(&self) -> Result<SessionSnapshot, EngineError> {
            unreachable!()
        }
    }
    #[async_trait::async_trait]
    impl AgentTurnPort for SubMockEngine {
        async fn send_turn(&self, _: &str) -> Result<TurnDispatchResult, EngineError> {
            unreachable!()
        }
        async fn send_turn_for_thread(
            &self,
            _: &str,
            _: &str,
        ) -> Result<TurnDispatchResult, EngineError> {
            unreachable!()
        }
        async fn resolve_permission(
            &self,
            _: PermissionDecisionPayload,
        ) -> Result<EngineEvent, EngineError> {
            unreachable!()
        }
        async fn cancel_turn(&self, _: &str) -> Result<(), EngineError> {
            unreachable!()
        }
    }
    #[async_trait::async_trait]
    impl ShellUseCasePort for SubMockEngine {
        async fn run_shell_command(
            &self,
            _: &str,
            _: &str,
        ) -> Result<ShellCommandResult, EngineError> {
            unreachable!()
        }
    }
    impl ProfileUseCasePort for SubMockEngine {}
    impl ServerInfoPort for SubMockEngine {}
    impl AgentSessionPort for SubMockEngine {}
    impl TerminalPtyUseCasePort for SubMockEngine {}
    impl WorktreeUseCasePort for SubMockEngine {}
    impl crate::engine::RaceUseCasePort for SubMockEngine {}
    impl crate::engine::SnapshotUseCasePort for SubMockEngine {}
    impl crate::engine::ReviewInboxPort for SubMockEngine {}
    impl AutocompleteContextPort for SubMockEngine {}
    #[async_trait::async_trait]
    impl EngineEventPort for SubMockEngine {
        async fn ping(&self) -> Result<(), EngineError> {
            Ok(())
        }
        async fn subscribe_events(
            &self,
        ) -> Result<Option<mpsc::Receiver<EngineStreamEvent>>, EngineError> {
            if self.fail {
                Err(EngineError::Transport("stream boom".into()))
            } else {
                Ok(None)
            }
        }
    }

    let temp = tempfile::tempdir().expect("tempdir");
    for (idx, fail) in [(0, false), (1, true)] {
        let sock = temp.path().join(format!("sub_{idx}.sock"));
        let sock_clone = sock.clone();
        let server = tokio::spawn(async move {
            let _ = run_daemon_with_engine(sock_clone, Arc::new(SubMockEngine { fail })).await;
        });
        wait_for_socket_ready(&sock).await;

        let stream = UnixStream::connect(&sock).await.expect("connect");
        let (read, mut writer) = stream.into_split();
        writer
            .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"session.subscribe_events\",\"params\":{}}\n")
            .await
            .expect("write");
        writer.flush().await.expect("flush");

        let mut reader = BufReader::new(read);
        let mut line = String::new();
        let n = timeout(Duration::from_millis(500), reader.read_line(&mut line))
            .await
            .expect("response line")
            .expect("read");
        assert!(n > 0, "expected JSON-RPC error response, got EOF");
        let resp: Value = serde_json::from_str(line.trim()).expect("valid json");
        assert!(
            resp.get("result").is_none(),
            "must not send subscribed ACK on failure: {resp}"
        );
        assert!(
            resp.get("error").is_some(),
            "expected JSON-RPC error: {resp}"
        );
        if fail {
            assert!(resp["error"]["message"]
                .as_str()
                .unwrap()
                .contains("stream boom"));
        }
        server.abort();
        let _ = server.await;
    }
}

#[tokio::test]
async fn daemon_shutdown_does_not_unlink_replaced_socket_with_different_inode() {
    let temp = tempfile::tempdir().expect("tempdir");
    let sock = temp.path().join("replace.sock");
    let engine = Arc::new(crate::engine::InProcessEngine::in_memory().expect("engine"));
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();

    let sock_clone = sock.clone();
    let handle = tokio::spawn(async move {
        run_daemon_with_engine_until(
            sock_clone,
            engine,
            async move {
                let _ = shutdown_rx.await;
            },
            || async {},
        )
        .await
    });

    wait_for_socket_ready(&sock).await;
    // Simulate another daemon replacing the socket file on disk with a new inode.
    std::fs::remove_file(&sock).expect("remove original sock");
    let replacement = std::os::unix::net::UnixListener::bind(&sock).expect("bind replacement sock");
    use std::os::unix::fs::MetadataExt;
    let replacement_ino = std::fs::symlink_metadata(&sock).unwrap().ino();

    let _ = shutdown_tx.send(());
    handle.await.expect("join").expect("clean daemon exit");

    assert!(
        sock.exists(),
        "old daemon shutdown must NOT unlink replacement socket with different inode"
    );
    assert_eq!(
        std::fs::symlink_metadata(&sock).unwrap().ino(),
        replacement_ino
    );
    drop(replacement);
}

#[tokio::test]
async fn daemon_rejects_oversized_ndjson_request_line() {
    let temp = tempfile::tempdir().expect("tempdir");
    let sock = temp.path().join("oversized.sock");
    let engine = Arc::new(crate::engine::InProcessEngine::in_memory().expect("engine"));
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();

    let sock_clone = sock.clone();
    let handle = tokio::spawn(async move {
        run_daemon_with_engine_until(
            sock_clone,
            engine,
            async move {
                let _ = shutdown_rx.await;
            },
            || async {},
        )
        .await
    });

    wait_for_socket_ready(&sock).await;
    let mut stream = UnixStream::connect(&sock).await.expect("connect");
    let oversized_len = crate::daemon::MAX_NDJSON_FRAME_BYTES + 1024;
    let mut payload = Vec::with_capacity(oversized_len + 2);
    payload.extend_from_slice(
        b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"session.ping\",\"params\":{\"pad\":\"",
    );
    payload.resize(oversized_len, b'a');
    payload.extend_from_slice(b"\"}}\n");
    let _ = stream.write_all(&payload).await;
    let _ = stream.flush().await;

    let mut reader = BufReader::new(stream);
    let mut resp = String::new();
    let n = timeout(Duration::from_secs(2), reader.read_line(&mut resp))
        .await
        .expect("daemon must respond or close promptly")
        .unwrap_or(0);
    if n > 0 {
        let val: Value = serde_json::from_str(resp.trim()).expect("valid error json");
        assert!(
            val.get("error").is_some(),
            "expected error response, got: {val}"
        );
    }

    let _ = shutdown_tx.send(());
    handle.await.expect("join").expect("clean exit");
}
