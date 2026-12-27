use std::path::{Path, PathBuf};
use std::time::Duration;

use async_trait::async_trait;
use clap::Parser;
use grein_cli::engine::ThreadUseCasePort;
use grein_cli::{
    run_daemon_with_socket_and_db, validate_remote_cli_args, Cli, RemoteError, RemoteTarget,
    RemoteTransportPort, RemoteTunnelHandle, UnixSocketEngineClient,
};

struct FakeTunnelHandle {
    socket_path: PathBuf,
    host: String,
    alive: bool,
}

impl RemoteTunnelHandle for FakeTunnelHandle {
    fn local_socket_path(&self) -> &Path {
        &self.socket_path
    }

    fn host(&self) -> &str {
        &self.host
    }

    fn is_alive(&mut self) -> bool {
        self.alive
    }
}

struct FakeTunnelTransport {
    socket_path: PathBuf,
}

#[async_trait]
impl RemoteTransportPort for FakeTunnelTransport {
    async fn open_tunnel(
        &self,
        target: &RemoteTarget,
    ) -> Result<Box<dyn RemoteTunnelHandle>, RemoteError> {
        Ok(Box::new(FakeTunnelHandle {
            socket_path: self.socket_path.clone(),
            host: target.host().to_string(),
            alive: true,
        }))
    }
}

#[test]
fn validate_remote_cli_args_enforces_flag_constraints_and_target_validation() {
    let valid = Cli::try_parse_from(["grein", "--remote", "devbox"]).expect("parse valid --remote");
    let target = validate_remote_cli_args(&valid)
        .expect("valid remote args")
        .expect("Some(RemoteTarget)");
    assert_eq!(target.host(), "devbox");

    let sandbox = Cli::try_parse_from(["grein", "--remote", "devbox", "--sandbox"])
        .expect("parse --remote --sandbox");
    let sandbox_err =
        validate_remote_cli_args(&sandbox).expect_err("--remote + --sandbox must fail");
    assert!(
        sandbox_err.contains("--sandbox"),
        "unexpected error: {sandbox_err}"
    );

    let menu = Cli::try_parse_from(["grein", "--remote", "devbox", "--menu"])
        .expect("parse --remote --menu");
    let menu_err = validate_remote_cli_args(&menu).expect_err("--remote + --menu must fail");
    assert!(menu_err.contains("--menu"), "unexpected error: {menu_err}");

    let subcmd = Cli::try_parse_from(["grein", "--remote", "devbox", "daemon", "status"])
        .expect("parse --remote daemon status");
    let subcmd_err =
        validate_remote_cli_args(&subcmd).expect_err("--remote + subcommand must fail");
    assert!(
        subcmd_err.contains("subcommands"),
        "unexpected error: {subcmd_err}"
    );

    let bad_host =
        Cli::try_parse_from(["grein", "--remote=-badflag"]).expect("parse --remote=-badflag");
    assert!(
        validate_remote_cli_args(&bad_host).is_err(),
        "leading dash host must be rejected"
    );
}

#[tokio::test]
async fn remote_transport_attaches_to_existing_daemon_without_creating_local_workspace_root() {
    let temp = tempfile::Builder::new()
        .prefix("gr-")
        .tempdir_in("/tmp")
        .expect("create short tempdir");
    let socket_path = temp.path().join("daemon.sock");
    let db_path = temp.path().join("session.db");
    let remote_cwd = temp.path().join("remote-project");
    let unrelated_local_cwd = temp.path().join("unrelated-local-cwd");
    std::fs::create_dir_all(&remote_cwd).expect("mkdir remote cwd");
    std::fs::create_dir_all(&unrelated_local_cwd).expect("mkdir unrelated local cwd");

    let daemon_sock = socket_path.clone();
    let daemon_db = db_path.clone();
    let daemon_handle = tokio::spawn(async move {
        let _ = run_daemon_with_socket_and_db(daemon_sock, daemon_db).await;
    });

    let mut ready = false;
    for _ in 0..100 {
        if socket_path.exists() && tokio::net::UnixStream::connect(&socket_path).await.is_ok() {
            ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        ready,
        "test daemon did not become ready at {}",
        socket_path.display()
    );

    let remote_cwd_str = remote_cwd.to_string_lossy().into_owned();
    let unrelated_cwd_str = unrelated_local_cwd.to_string_lossy().into_owned();

    let local_client = UnixSocketEngineClient::connect(&socket_path)
        .await
        .expect("connect local client");
    let seeded = local_client
        .create_root_thread_in_cwd(Some("existing-remote-thread"), Some(&remote_cwd_str))
        .await
        .expect("seed remote thread");
    let local_threads = local_client
        .list_threads()
        .await
        .expect("list local threads");
    assert!(
        local_threads
            .iter()
            .any(|t| t.thread_id == seeded.thread_id),
        "seeded thread must appear in daemon thread list"
    );

    let target = RemoteTarget::parse("devbox", None).expect("parse target");
    let transport = FakeTunnelTransport {
        socket_path: socket_path.clone(),
    };
    let tunnel = transport.open_tunnel(&target).await.expect("open tunnel");

    let remote_client = UnixSocketEngineClient::connect(tunnel.local_socket_path())
        .await
        .expect("connect via tunnel socket");
    let info = remote_client
        .fetch_server_info()
        .await
        .expect("fetch_server_info over tunnel");
    assert!(!info.version.is_empty());

    let remote_threads = remote_client
        .list_threads()
        .await
        .expect("list threads over tunnel");
    let local_ids: Vec<&str> = local_threads.iter().map(|t| t.thread_id.as_str()).collect();
    let remote_ids: Vec<&str> = remote_threads
        .iter()
        .map(|t| t.thread_id.as_str())
        .collect();
    assert_eq!(remote_ids, local_ids);

    let metadata = remote_client
        .thread_metadata()
        .await
        .expect("thread metadata over tunnel");
    assert!(
        metadata.iter().all(|m| {
            m.cwd.as_deref() != Some(unrelated_cwd_str.as_str())
                && m.workspace_root.as_deref() != Some(unrelated_cwd_str.as_str())
        }),
        "attaching over remote tunnel must not create a workspace root for an unrelated local CWD"
    );

    daemon_handle.abort();
    let _ = daemon_handle.await;
}
