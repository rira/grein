use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use assert_cmd::Command;
use async_trait::async_trait;
use clap::Parser;
use grein_cli::bootstrap::{run_remote_session_with_transport_and_runner, BootstrapConfig};
use grein_cli::engine::ThreadUseCasePort;
use grein_cli::sandbox_prefs::SandboxPreferenceRepository;
use grein_cli::{
    run_daemon_with_socket_and_db, validate_remote_cli_args, Cli, RemoteError, RemoteTarget,
    RemoteTransportPort, RemoteTunnelHandle, UnixSocketEngineClient,
};
use grein_core::port::outbound::PreferenceRepository;
use grein_tui::TuiExitReason;
use predicates::prelude::*;

struct FakeTunnelHandle {
    socket_path: PathBuf,
    host: String,
    alive: bool,
    shutdown_called: Arc<AtomicBool>,
}

#[async_trait]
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

    async fn shutdown(&mut self) {
        self.shutdown_called.store(true, Ordering::SeqCst);
    }
}

struct FakeTunnelTransport {
    socket_path: PathBuf,
    shutdown_called: Arc<AtomicBool>,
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
            shutdown_called: Arc::clone(&self.shutdown_called),
        }))
    }
}

#[test]
fn validate_remote_cli_args_accepts_valid_host() {
    let valid = Cli::try_parse_from(["grein", "--remote", "devbox"]).expect("parse valid --remote");
    let target = validate_remote_cli_args(&valid)
        .expect("valid remote args")
        .expect("Some(RemoteTarget)");
    assert_eq!(target.host(), "devbox");
}

#[test]
fn validate_remote_cli_args_rejects_sandbox() {
    let sandbox = Cli::try_parse_from(["grein", "--remote", "devbox", "--sandbox"])
        .expect("parse --remote --sandbox");
    let err = validate_remote_cli_args(&sandbox).expect_err("--remote + --sandbox must fail");
    assert!(err.contains("--sandbox"), "unexpected error: {err}");
}

#[test]
fn validate_remote_cli_args_rejects_menu() {
    let menu = Cli::try_parse_from(["grein", "--remote", "devbox", "--menu"])
        .expect("parse --remote --menu");
    let err = validate_remote_cli_args(&menu).expect_err("--remote + --menu must fail");
    assert!(err.contains("--menu"), "unexpected error: {err}");
}

#[test]
fn validate_remote_cli_args_rejects_profile() {
    let profile = Cli::try_parse_from(["grein", "--remote", "devbox", "--profile", "work"])
        .expect("parse --remote --profile");
    let err = validate_remote_cli_args(&profile).expect_err("--remote + --profile must fail");
    assert!(err.contains("--profile"), "unexpected error: {err}");
}

#[test]
fn validate_remote_cli_args_rejects_subcommand() {
    let subcmd = Cli::try_parse_from(["grein", "--remote", "devbox", "daemon", "status"])
        .expect("parse --remote daemon status");
    let err = validate_remote_cli_args(&subcmd).expect_err("--remote + subcommand must fail");
    assert!(err.contains("subcommands"), "unexpected error: {err}");
}

#[test]
fn validate_remote_cli_args_rejects_leading_dash_host() {
    let bad_host =
        Cli::try_parse_from(["grein", "--remote=-badflag"]).expect("parse --remote=-badflag");
    assert!(
        validate_remote_cli_args(&bad_host).is_err(),
        "leading dash host must be rejected"
    );
}

#[test]
fn cli_binary_rejects_remote_with_sandbox() {
    Command::cargo_bin("grein")
        .expect("grein bin")
        .args(["--remote", "devbox", "--sandbox"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("--sandbox"));
}

#[test]
fn cli_binary_rejects_remote_with_profile() {
    Command::cargo_bin("grein")
        .expect("grein bin")
        .args(["--remote", "devbox", "--profile", "work"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("--profile"));
}

#[test]
fn cli_binary_rejects_remote_with_menu() {
    Command::cargo_bin("grein")
        .expect("grein bin")
        .args(["--remote", "devbox", "--menu"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("--menu"));
}

#[test]
fn cli_binary_rejects_remote_with_subcommand() {
    Command::cargo_bin("grein")
        .expect("grein bin")
        .args(["--remote", "devbox", "daemon", "status"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("subcommands"));
}

#[test]
fn cli_binary_rejects_remote_leading_dash_host() {
    Command::cargo_bin("grein")
        .expect("grein bin")
        .arg("--remote=-badflag")
        .assert()
        .failure()
        .stderr(predicate::str::contains("'-'"));
}

#[test]
fn cli_binary_rejects_remote_without_tty() {
    Command::cargo_bin("grein")
        .expect("grein bin")
        .args(["--remote", "devbox"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("interactive terminal"));
}

#[tokio::test]
async fn run_remote_session_attaches_without_creating_local_workspace_root() {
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

    let local_client = UnixSocketEngineClient::connect(&socket_path)
        .await
        .expect("connect local client");
    let seeded = local_client
        .create_root_thread_in_cwd(Some("existing-remote-thread"), Some(&remote_cwd_str))
        .await
        .expect("seed remote thread");
    let threads_before: Vec<String> = local_client
        .list_threads()
        .await
        .expect("list threads before")
        .into_iter()
        .map(|t| t.thread_id)
        .collect();

    let shutdown_called = Arc::new(AtomicBool::new(false));
    let target = RemoteTarget::parse("devbox", None).expect("parse target");
    let transport = FakeTunnelTransport {
        socket_path: socket_path.clone(),
        shutdown_called: Arc::clone(&shutdown_called),
    };
    let mut config =
        BootstrapConfig::from_env(grein_cli::bootstrap::adapter::InitialSessionMode::Terminal);
    config.cwd = unrelated_local_cwd.clone();
    let prefs: Arc<dyn PreferenceRepository> =
        Arc::new(SandboxPreferenceRepository::from_path(None).expect("sandbox prefs"));

    let mut calls = 0usize;
    run_remote_session_with_transport_and_runner(
        &target,
        &transport,
        &config,
        prefs,
        |_port, services| {
            calls += 1;
            let host = services.remote_host.clone();
            let attached = services.attached_to_daemon;
            let sandbox = services.sandbox_mode;
            async move {
                assert_eq!(host.as_deref(), Some("devbox"));
                assert!(attached);
                assert!(!sandbox);
                if calls == 1 {
                    Ok(TuiExitReason::Reload)
                } else {
                    Ok(TuiExitReason::Quit)
                }
            }
        },
    )
    .await
    .expect("remote session loop");

    assert_eq!(calls, 2, "Reload should loop and Quit should exit");
    assert!(
        shutdown_called.load(Ordering::SeqCst),
        "tunnel shutdown must be awaited on exit"
    );

    let threads_after: Vec<String> = local_client
        .list_threads()
        .await
        .expect("list threads after")
        .into_iter()
        .map(|t| t.thread_id)
        .collect();
    assert!(
        threads_after.iter().any(|id| id == &seeded.thread_id),
        "seeded remote thread must remain present"
    );
    assert_eq!(
        threads_after, threads_before,
        "remote attach must not create any root thread for unrelated local cwd"
    );

    daemon_handle.abort();
    let _ = daemon_handle.await;
}
