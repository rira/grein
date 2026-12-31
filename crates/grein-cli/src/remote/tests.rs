use std::path::{Path, PathBuf};
use std::time::Duration;

use super::ssh_provider::SshSocketForwardProvider;
use super::{validate_remote_socket_path, RemoteError, RemoteTarget, RemoteTransportPort};
use crate::daemon_ctl::DaemonStatusOutput;
use crate::test_env::write_executable_script;

fn is_pid_alive(pid: u32) -> bool {
    std::process::Command::new("/bin/sh")
        .args(["-c", "kill -0 \"$1\"", "sh", &pid.to_string()])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn fake_ssh_helper_if_invoked() {
    if std::env::var_os("GREIN_FAKE_SSH_HELPER").is_none() {
        return;
    }
    let args_path = std::env::var("GREIN_FAKE_SSH_ARGS_FILE").expect("args file");
    let log_path = std::env::var("GREIN_FAKE_SSH_LOG_FILE").expect("log file");
    let pid_path = std::env::var("GREIN_FAKE_SSH_PID_FILE").expect("pid file");

    let raw_args = std::fs::read(&args_path).expect("read args file");
    let args: Vec<String> = raw_args
        .split(|&b| b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .collect();

    use std::io::Write;
    let mut log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .expect("open log file");
    writeln!(log, "{}", serde_json::to_string(&args).expect("json")).expect("write log");

    if std::env::var_os("GREIN_FAKE_SSH_LOG_ONLY").is_some() {
        std::process::exit(0);
    }

    let Some(l_idx) = args.iter().position(|a| a == "-L") else {
        eprintln!("missing -L flag");
        std::process::exit(2);
    };
    let spec = &args[l_idx + 1];
    let (local_path, _remote_path) = spec.split_once(':').expect("local:remote");

    std::fs::write(&pid_path, std::process::id().to_string()).expect("write pid");

    let listener = std::os::unix::net::UnixListener::bind(local_path).expect("bind unix socket");
    listener.set_nonblocking(true).expect("set nonblocking");
    loop {
        match listener.accept() {
            Ok((_stream, _)) => {}
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => break,
        }
    }
    std::process::exit(0);
}

#[test]
#[ignore = "invoked via fake-ssh wrapper script"]
fn fake_ssh_helper_entry() {
    fake_ssh_helper_if_invoked();
}

fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

fn fake_forwarding_ssh_script(log_path: &Path, pid_path: &Path, remote_socket: &str) -> String {
    let exe = std::env::current_exe().expect("current_exe");
    let args_file = log_path.with_extension("args");
    let status_json = serde_json::to_string(&DaemonStatusOutput {
        running: true,
        pid: Some(12345),
        pid_alive: true,
        socket_path: PathBuf::from(remote_socket),
        pid_path: PathBuf::from("/tmp/remote.pid"),
        socket_exists: true,
        socket_reachable: true,
        stale: false,
    })
    .expect("serialize daemon status fixture");
    format!(
        r#"#!/bin/sh
printf '%s\0' "$@" > {args_file}
case " $* " in
    *" grein "*" status "*)
        GREIN_FAKE_SSH_HELPER=1 \
        GREIN_FAKE_SSH_LOG_ONLY=1 \
        GREIN_FAKE_SSH_ARGS_FILE={args_file} \
        GREIN_FAKE_SSH_LOG_FILE={log_path} \
        GREIN_FAKE_SSH_PID_FILE={pid_path} \
        {exe} --exact --ignored remote::tests::fake_ssh_helper_entry >/dev/null 2>&1
        printf '%s\n' {status_json}
        exit 0
        ;;
esac
GREIN_FAKE_SSH_HELPER=1 \
GREIN_FAKE_SSH_ARGS_FILE={args_file} \
GREIN_FAKE_SSH_LOG_FILE={log_path} \
GREIN_FAKE_SSH_PID_FILE={pid_path} \
exec {exe} --exact --ignored remote::tests::fake_ssh_helper_entry
"#,
        args_file = sh_quote(&args_file.to_string_lossy()),
        log_path = sh_quote(&log_path.to_string_lossy()),
        pid_path = sh_quote(&pid_path.to_string_lossy()),
        exe = sh_quote(&exe.to_string_lossy()),
        status_json = sh_quote(&status_json),
    )
}

#[test]
fn parse_rejects_empty_and_whitespace_host() {
    for host in ["", "   ", "\t\n"] {
        assert!(
            matches!(
                RemoteTarget::parse(host, None),
                Err(RemoteError::InvalidTarget(_))
            ),
            "expected InvalidTarget for {host:?}"
        );
    }
}

#[test]
fn parse_rejects_leading_dash_host() {
    for host in ["-oProxyCommand=id", "--help", " -h"] {
        assert!(
            matches!(
                RemoteTarget::parse(host, None),
                Err(RemoteError::InvalidTarget(_))
            ),
            "expected InvalidTarget for {host:?}"
        );
    }
}

#[test]
fn parse_rejects_control_chars_and_internal_whitespace_in_host() {
    for host in [
        "user@host\nfoo",
        "host\0bar",
        "host\rname",
        "host\u{0085}name",
        "host\u{009B}name",
        "user host",
        "host\tname",
    ] {
        assert!(
            matches!(
                RemoteTarget::parse(host, None),
                Err(RemoteError::InvalidTarget(_))
            ),
            "expected InvalidTarget for {host:?}"
        );
    }
}

#[test]
fn parse_trims_valid_host_and_preserves_socket() {
    let target = RemoteTarget::parse("  dev@box.internal  ", Some(PathBuf::from("/tmp/g.sock")))
        .expect("valid target");
    assert_eq!(target.host(), "dev@box.internal");
    assert_eq!(target.remote_socket(), Some(Path::new("/tmp/g.sock")));
}

#[test]
fn validate_remote_socket_path_rejects_invalid_inputs() {
    for raw in [
        "",
        "relative/daemon.sock",
        "/tmp/bad:path.sock",
        "/tmp/bad\npath.sock",
        "/tmp/bad\0path.sock",
        "/tmp/bad\rpath.sock",
        "/tmp/bad\u{0085}path.sock",
        "/tmp/bad\u{009B}path.sock",
    ] {
        assert!(
            matches!(
                validate_remote_socket_path(raw),
                Err(RemoteError::SocketPathInvalid(_))
            ),
            "expected SocketPathInvalid for {raw:?}"
        );
    }
}

#[test]
fn validate_remote_socket_path_accepts_absolute_path() {
    assert_eq!(
        validate_remote_socket_path("/run/user/1000/grein.sock").expect("valid path"),
        PathBuf::from("/run/user/1000/grein.sock")
    );
}

#[cfg(unix)]
#[test]
fn parse_rejects_non_utf8_remote_socket() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    let bad = PathBuf::from(OsString::from_vec(vec![b'/', 0xff, b's']));
    assert!(matches!(
        RemoteTarget::parse("dev@box", Some(bad)),
        Err(RemoteError::SocketPathInvalid(_))
    ));
}

#[tokio::test]
async fn open_tunnel_returns_daemon_not_running_when_probe_reports_stopped() {
    let temp = tempfile::tempdir().expect("tempdir");
    let ssh_script = temp.path().join("fake-ssh");
    let stopped_json = serde_json::to_string(&DaemonStatusOutput {
        running: false,
        pid: None,
        pid_alive: false,
        socket_path: PathBuf::from("/tmp/remote.sock"),
        pid_path: PathBuf::from("/tmp/remote.pid"),
        socket_exists: false,
        socket_reachable: false,
        stale: false,
    })
    .expect("serialize stopped status fixture");
    write_executable_script(
        &ssh_script,
        &format!("#!/bin/sh\nprintf '%s\\n' {}\n", sh_quote(&stopped_json)),
    );

    let provider = SshSocketForwardProvider::with_config(
        ssh_script,
        Duration::from_secs(5),
        Duration::from_secs(5),
    );
    let target = RemoteTarget::parse("dev@example.internal", None).expect("target");
    let err = match provider.open_tunnel(&target).await {
        Ok(_) => panic!("expected DaemonNotRunning error"),
        Err(err) => err,
    };

    assert!(
        matches!(err, RemoteError::DaemonNotRunning { .. }),
        "unexpected error: {err:?}"
    );
    assert!(
        err.to_string().contains("grein daemon start"),
        "display should mention startup command: {err}"
    );
}

#[tokio::test]
async fn open_tunnel_forwards_socket_and_cleans_up_on_shutdown() {
    let temp = tempfile::tempdir().expect("tempdir");
    let ssh_script = temp.path().join("fake-ssh");
    let log_path = temp.path().join("calls.jsonl");
    let pid_path = temp.path().join("ssh.pid");
    write_executable_script(
        &ssh_script,
        &fake_forwarding_ssh_script(&log_path, &pid_path, "/tmp/remote.sock"),
    );

    let provider = SshSocketForwardProvider::with_config(
        ssh_script,
        Duration::from_secs(5),
        Duration::from_secs(5),
    );
    let target = RemoteTarget::parse("dev@example.internal", None).expect("target");
    let mut handle = provider.open_tunnel(&target).await.expect("open tunnel");

    let local_sock = handle.local_socket_path().to_path_buf();
    let sock_dir = local_sock.parent().expect("socket parent").to_path_buf();
    assert!(local_sock.exists(), "forwarded local socket should exist");
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::fs::PermissionsExt;

        assert!(
            local_sock.as_os_str().as_bytes().len() < 104,
            "local socket path too long: {}",
            local_sock.display()
        );
        let mode = std::fs::metadata(&sock_dir)
            .expect("dir metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o700, "socket dir must be private 0700");
    }
    assert_eq!(handle.host(), "dev@example.internal");
    assert!(handle.is_alive(), "tunnel process should be alive");

    let pid: u32 = std::fs::read_to_string(&pid_path)
        .expect("read pid file")
        .trim()
        .parse()
        .expect("parse pid");

    let calls: Vec<Vec<String>> = std::fs::read_to_string(&log_path)
        .expect("read call log")
        .lines()
        .map(|line| serde_json::from_str(line).expect("parse call args"))
        .collect();
    assert_eq!(calls.len(), 2, "expected probe then forward call");

    handle.shutdown().await;

    assert!(
        !local_sock.exists(),
        "local socket should be removed on shutdown"
    );
    assert!(
        !sock_dir.exists(),
        "socket dir should be removed on shutdown"
    );
    assert!(
        !is_pid_alive(pid),
        "fake ssh child should be terminated on shutdown"
    );
}

#[tokio::test]
async fn open_tunnel_drop_cleans_up_child_and_socket_dir_async() {
    let temp = tempfile::tempdir().expect("tempdir");
    let ssh_script = temp.path().join("fake-ssh");
    let log_path = temp.path().join("calls.jsonl");
    let pid_path = temp.path().join("ssh.pid");
    write_executable_script(
        &ssh_script,
        &fake_forwarding_ssh_script(&log_path, &pid_path, "/tmp/remote.sock"),
    );

    let provider = SshSocketForwardProvider::with_config(
        ssh_script,
        Duration::from_secs(5),
        Duration::from_secs(5),
    );
    let target = RemoteTarget::parse("dev@example.internal", None).expect("target");
    let handle = provider.open_tunnel(&target).await.expect("open tunnel");
    let local_sock = handle.local_socket_path().to_path_buf();
    let sock_dir = local_sock.parent().expect("socket parent").to_path_buf();
    let pid: u32 = std::fs::read_to_string(&pid_path)
        .expect("read pid file")
        .trim()
        .parse()
        .expect("parse pid");

    drop(handle);

    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while (sock_dir.exists() || is_pid_alive(pid)) && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        !sock_dir.exists(),
        "socket dir should be removed after drop"
    );
    assert!(
        !is_pid_alive(pid),
        "fake ssh child should be reaped after drop"
    );
}

#[tokio::test]
async fn probe_exit_255_with_grein_in_stderr_returns_ssh_failed() {
    let temp = tempfile::tempdir().expect("tempdir");
    let ssh_script = temp.path().join("fake-ssh");
    write_executable_script(
        &ssh_script,
        r#"#!/bin/sh
printf '%s\n' 'ssh: Could not resolve hostname grein-prod.internal: Name or service not known' >&2
exit 255
"#,
    );

    let provider = SshSocketForwardProvider::with_config(
        ssh_script,
        Duration::from_secs(5),
        Duration::from_secs(5),
    );
    let target = RemoteTarget::parse("grein-prod.internal", None).expect("target");
    let err = match provider.open_tunnel(&target).await {
        Ok(_) => panic!("expected SshFailed"),
        Err(err) => err,
    };
    match err {
        RemoteError::SshFailed(msg) => {
            assert!(msg.contains("grein-prod.internal"), "{msg}");
            assert!(
                !msg.contains("ssh-agent"),
                "DNS error should not show auth hint: {msg}"
            );
        }
        other => panic!("expected SshFailed, got {other:?}"),
    }
}

#[tokio::test]
async fn probe_exit_127_returns_ssh_failed_missing_binary() {
    let temp = tempfile::tempdir().expect("tempdir");
    let ssh_script = temp.path().join("fake-ssh");
    write_executable_script(
        &ssh_script,
        r#"#!/bin/sh
printf '%s\n' 'sh: grein: command not found' >&2
exit 127
"#,
    );

    let provider = SshSocketForwardProvider::with_config(
        ssh_script,
        Duration::from_secs(5),
        Duration::from_secs(5),
    );
    let target = RemoteTarget::parse("dev@example.internal", None).expect("target");
    let err = match provider.open_tunnel(&target).await {
        Ok(_) => panic!("expected SshFailed"),
        Err(err) => err,
    };
    match err {
        RemoteError::SshFailed(msg) => assert!(msg.contains("not found"), "{msg}"),
        other => panic!("expected SshFailed, got {other:?}"),
    }
}

#[tokio::test]
async fn probe_timeout_returns_tunnel_timeout() {
    let temp = tempfile::tempdir().expect("tempdir");
    let ssh_script = temp.path().join("fake-ssh");
    write_executable_script(
        &ssh_script,
        r#"#!/bin/sh
sleep 5
"#,
    );

    let provider = SshSocketForwardProvider::with_config(
        ssh_script,
        Duration::from_millis(150),
        Duration::from_secs(5),
    );
    let target = RemoteTarget::parse("dev@example.internal", None).expect("target");
    let err = match provider.open_tunnel(&target).await {
        Ok(_) => panic!("expected TunnelTimeout"),
        Err(err) => err,
    };
    assert!(matches!(err, RemoteError::TunnelTimeout(_)), "{err:?}");
}

#[tokio::test]
async fn tunnel_connect_timeout_returns_timeout_and_cleans_up() {
    let temp = tempfile::tempdir().expect("tempdir");
    let ssh_script = temp.path().join("fake-ssh");
    let pid_path = temp.path().join("ssh.pid");
    write_executable_script(
        &ssh_script,
        &format!(
            "#!/bin/sh\nprintf '%s' \"$$\" > {}\nsleep 5\n",
            sh_quote(&pid_path.to_string_lossy())
        ),
    );

    let provider = SshSocketForwardProvider::with_config(
        ssh_script,
        Duration::from_secs(5),
        Duration::from_millis(400),
    );
    let target = RemoteTarget::parse(
        "dev@example.internal",
        Some(PathBuf::from("/custom/remote.sock")),
    )
    .expect("target");
    let err = match provider.open_tunnel(&target).await {
        Ok(_) => panic!("expected TunnelTimeout"),
        Err(err) => err,
    };
    assert!(matches!(err, RemoteError::TunnelTimeout(_)), "{err:?}");

    let raw_pid = std::fs::read_to_string(&pid_path)
        .expect("fake ssh must record its PID before connect timeout elapses");
    let pid: u32 = raw_pid.trim().parse().expect("valid numeric PID");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while is_pid_alive(pid) && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!is_pid_alive(pid), "timed-out ssh child must be reaped");
}

#[tokio::test]
async fn probe_exit_0_with_command_not_found_stderr_warning_succeeds() {
    let temp = tempfile::tempdir().expect("tempdir");
    let ssh_script = temp.path().join("fake-ssh");
    let log_path = temp.path().join("calls.jsonl");
    let pid_path = temp.path().join("ssh.pid");
    let base_script = fake_forwarding_ssh_script(&log_path, &pid_path, "/tmp/remote.sock");
    let patched = base_script.replace(
        "        printf '%s\\n'",
        "        printf '%s\\n' 'zsh:1: command not found: benign_rc_tool' >&2\n        printf '%s\\n'",
    );
    assert_ne!(patched, base_script, "script patch must apply");
    write_executable_script(&ssh_script, &patched);

    let provider = SshSocketForwardProvider::with_config(
        ssh_script,
        Duration::from_secs(5),
        Duration::from_secs(5),
    );
    let target = RemoteTarget::parse("dev@example.internal", None).expect("target");
    let mut handle = provider
        .open_tunnel(&target)
        .await
        .expect("benign stderr warning on exit 0 must not fail probe");
    assert!(handle.is_alive());
    handle.shutdown().await;
}

#[tokio::test]
async fn open_tunnel_surfaces_early_ssh_exit_stderr() {
    let temp = tempfile::tempdir().expect("tempdir");
    let ssh_script = temp.path().join("fake-ssh");
    write_executable_script(
        &ssh_script,
        r#"#!/bin/sh
printf '%s\n' 'Permission denied (publickey).' >&2
exit 255
"#,
    );

    let provider = SshSocketForwardProvider::with_config(
        ssh_script,
        Duration::from_secs(5),
        Duration::from_secs(5),
    );
    let target = RemoteTarget::parse(
        "dev@example.internal",
        Some(PathBuf::from("/tmp/remote.sock")),
    )
    .expect("target");
    let err = match provider.open_tunnel(&target).await {
        Ok(_) => panic!("expected SshFailed error"),
        Err(err) => err,
    };

    match err {
        RemoteError::SshFailed(msg) => {
            assert!(
                msg.contains("Permission denied"),
                "expected stderr detail, got: {msg}"
            );
        }
        other => panic!("expected SshFailed, got: {other:?}"),
    }
}

#[tokio::test]
async fn open_tunnel_with_explicit_remote_socket_skips_probe() {
    let temp = tempfile::tempdir().expect("tempdir");
    let ssh_script = temp.path().join("fake-ssh");
    let log_path = temp.path().join("calls.jsonl");
    let pid_path = temp.path().join("ssh.pid");
    write_executable_script(
        &ssh_script,
        &fake_forwarding_ssh_script(&log_path, &pid_path, "/unused/probe.sock"),
    );

    let provider = SshSocketForwardProvider::with_config(
        ssh_script,
        Duration::from_secs(5),
        Duration::from_secs(5),
    );
    let target = RemoteTarget::parse(
        "dev@example.internal",
        Some(PathBuf::from("/custom/remote.sock")),
    )
    .expect("target");
    let handle = provider.open_tunnel(&target).await.expect("open tunnel");
    let local_sock = handle.local_socket_path().to_path_buf();

    let calls: Vec<Vec<String>> = std::fs::read_to_string(&log_path)
        .expect("read call log")
        .lines()
        .map(|line| serde_json::from_str(line).expect("parse call args"))
        .collect();
    assert_eq!(calls.len(), 1, "expected only forward call without probe");
    let args = &calls[0];
    assert!(args.iter().any(|a| a == "-N"));
    let expected_forward = format!("{}:/custom/remote.sock", local_sock.display());
    assert!(
        args.iter().any(|a| a == &expected_forward),
        "expected forward spec {expected_forward} in {args:?}"
    );
    assert!(args.iter().any(|a| a == "--"));
    assert_eq!(
        args.last().map(String::as_str),
        Some("dev@example.internal")
    );

    drop(handle);
}

#[test]
fn ssh_provider_argv_places_port_before_double_dash_and_user_host_after() {
    let group_target = grein_core::remote_group::RemoteGroupTarget::new("gpu.internal")
        .expect("host")
        .with_user("alice")
        .expect("user")
        .with_port(2222)
        .expect("port")
        .with_remote_socket("/run/user/1000/grein.sock")
        .expect("socket");
    let target = RemoteTarget::try_from(&group_target).expect("convert target");

    let probe = SshSocketForwardProvider::build_probe_args(&target, Duration::from_secs(10));
    let probe_sep = probe.iter().position(|a| a == "--").expect("probe --");
    let probe_p = probe.iter().position(|a| a == "-p").expect("probe -p");
    assert!(
        probe_p + 1 < probe_sep,
        "probe -p must precede --: {probe:?}"
    );
    assert_eq!(probe[probe_p + 1], "2222");
    assert_eq!(probe[probe_sep + 1], "alice@gpu.internal");
    assert!(probe.windows(2).any(|w| w == ["-o", "BatchMode=yes"]));
    assert!(probe
        .windows(2)
        .any(|w| w == ["-o", "ClearAllForwardings=yes"]));

    let tunnel = SshSocketForwardProvider::build_tunnel_args(
        &target,
        Path::new("/tmp/gr-1/s.sock"),
        Path::new("/run/user/1000/grein.sock"),
        Duration::from_secs(10),
    );
    let tunnel_sep = tunnel.iter().position(|a| a == "--").expect("tunnel --");
    let tunnel_p = tunnel.iter().position(|a| a == "-p").expect("tunnel -p");
    assert!(
        tunnel_p + 1 < tunnel_sep,
        "tunnel -p must precede --: {tunnel:?}"
    );
    assert_eq!(tunnel[tunnel_p + 1], "2222");
    assert_eq!(tunnel[tunnel_sep + 1], "alice@gpu.internal");
    assert!(tunnel.windows(2).any(|w| w == ["-o", "BatchMode=yes"]));
}

#[tokio::test]
async fn open_tunnel_passes_port_and_user_host_in_both_probe_and_tunnel_calls() {
    let temp = tempfile::tempdir().expect("tempdir");
    let ssh_script = temp.path().join("fake-ssh");
    let log_path = temp.path().join("calls.jsonl");
    let pid_path = temp.path().join("ssh.pid");
    write_executable_script(
        &ssh_script,
        &fake_forwarding_ssh_script(&log_path, &pid_path, "/tmp/remote.sock"),
    );

    let group_target = grein_core::remote_group::RemoteGroupTarget::new("box.internal")
        .expect("host")
        .with_user("bob")
        .expect("user")
        .with_port(2202)
        .expect("port");
    let target = RemoteTarget::try_from(&group_target).expect("target");

    let provider = SshSocketForwardProvider::with_config(
        ssh_script,
        Duration::from_secs(5),
        Duration::from_secs(5),
    );
    let mut handle = provider.open_tunnel(&target).await.expect("open tunnel");
    assert_eq!(handle.host(), "bob@box.internal");

    let calls: Vec<Vec<String>> = std::fs::read_to_string(&log_path)
        .expect("read call log")
        .lines()
        .map(|line| serde_json::from_str(line).expect("parse call args"))
        .collect();
    assert_eq!(calls.len(), 2, "expected probe then tunnel call");
    for call in &calls {
        let sep = call.iter().position(|a| a == "--").expect("--");
        let port_idx = call.iter().position(|a| a == "-p").expect("-p");
        assert!(port_idx + 1 < sep, "-p must precede -- in {call:?}");
        assert_eq!(call[port_idx + 1], "2202");
        assert_eq!(call[sep + 1], "bob@box.internal");
    }

    handle.shutdown().await;
}

#[test]
fn remote_target_rejects_invalid_user_and_zero_port() {
    for bad_user in ["", "-oProxyCommand=id", "alice;id", "alice bob"] {
        let err = RemoteTarget::parse("box.internal", None)
            .expect("host")
            .with_user(bad_user)
            .expect_err(&format!("expected invalid user for {bad_user:?}"));
        assert!(matches!(err, RemoteError::InvalidTarget(_)));
    }

    let double_at = RemoteTarget::parse("alice@box.internal", None)
        .expect("host")
        .with_user("bob")
        .expect_err("duplicate user prefix must fail");
    assert!(matches!(double_at, RemoteError::InvalidTarget(_)));

    let zero_port = RemoteTarget::parse("box.internal", None)
        .expect("host")
        .with_port(0)
        .expect_err("port 0 must fail");
    assert!(matches!(zero_port, RemoteError::InvalidTarget(_)));
}

#[test]
fn ssh_provider_argv_strips_ipv6_brackets_for_openssh_destination() {
    let group_target = grein_core::remote_group::RemoteGroupTarget::new("[::1]")
        .expect("ipv6 host")
        .with_user("alice")
        .expect("user")
        .with_port(2222)
        .expect("port");
    let target = RemoteTarget::try_from(&group_target).expect("convert target");
    assert_eq!(target.ssh_destination(), "alice@::1");

    let probe = SshSocketForwardProvider::build_probe_args(&target, Duration::from_secs(10));
    let sep = probe.iter().position(|a| a == "--").expect("--");
    assert_eq!(probe[sep + 1], "alice@::1");

    let tunnel = SshSocketForwardProvider::build_tunnel_args(
        &target,
        Path::new("/tmp/gr-1/s.sock"),
        Path::new("/run/user/1000/grein.sock"),
        Duration::from_secs(10),
    );
    let tunnel_sep = tunnel.iter().position(|a| a == "--").expect("--");
    assert_eq!(tunnel[tunnel_sep + 1], "alice@::1");
}
