use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use tempfile::TempDir;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::{Child, Command as TokioCommand};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::daemon_ctl::DaemonStatusOutput;

use super::{
    validate_remote_socket_path, RemoteError, RemoteTarget, RemoteTransportPort, RemoteTunnelHandle,
};

const DEFAULT_SSH_BIN: &str = "ssh";
const DEFAULT_PROBE_TIMEOUT: Duration = Duration::from_secs(15);
const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const POLL_INTERVAL: Duration = Duration::from_millis(25);
const CHILD_SHUTDOWN_TIMEOUT: Duration = Duration::from_millis(500);
const STDERR_WAIT_TIMEOUT: Duration = Duration::from_millis(250);
const MAX_CAPTURE_BYTES: usize = 64 * 1024;

pub struct SshSocketForwardProvider {
    ssh_bin: PathBuf,
    probe_timeout: Duration,
    connect_timeout: Duration,
}

impl Default for SshSocketForwardProvider {
    fn default() -> Self {
        Self {
            ssh_bin: PathBuf::from(DEFAULT_SSH_BIN),
            probe_timeout: DEFAULT_PROBE_TIMEOUT,
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
        }
    }
}

impl SshSocketForwardProvider {
    pub fn new() -> Self {
        Self::default()
    }

    #[cfg(test)]
    pub(super) fn with_config(
        ssh_bin: PathBuf,
        probe_timeout: Duration,
        connect_timeout: Duration,
    ) -> Self {
        Self {
            ssh_bin,
            probe_timeout,
            connect_timeout,
        }
    }

    fn connect_timeout_opt(timeout: Duration) -> String {
        let secs = timeout.as_secs().max(1);
        format!("ConnectTimeout={secs}")
    }

    pub(super) fn build_probe_args(target: &RemoteTarget, probe_timeout: Duration) -> Vec<String> {
        let connect_opt = Self::connect_timeout_opt(probe_timeout);
        let mut args = vec![
            "-T".to_string(),
            "-o".to_string(),
            "BatchMode=yes".to_string(),
            "-o".to_string(),
            connect_opt,
            "-o".to_string(),
            "RequestTTY=no".to_string(),
            "-o".to_string(),
            "ClearAllForwardings=yes".to_string(),
        ];
        if let Some(port) = target.port() {
            args.push("-p".to_string());
            args.push(port.to_string());
        }
        args.push("--".to_string());
        args.push(target.ssh_destination());
        args.extend([
            "grein".to_string(),
            "daemon".to_string(),
            "status".to_string(),
            "--json".to_string(),
        ]);
        args
    }

    pub(super) fn build_tunnel_args(
        target: &RemoteTarget,
        local_socket: &Path,
        remote_socket: &Path,
        connect_timeout: Duration,
    ) -> Vec<String> {
        let forward_spec = format!("{}:{}", local_socket.display(), remote_socket.display());
        let connect_opt = Self::connect_timeout_opt(connect_timeout);
        let mut args = vec![
            "-N".to_string(),
            "-o".to_string(),
            "BatchMode=yes".to_string(),
            "-o".to_string(),
            connect_opt,
            "-o".to_string(),
            "ExitOnForwardFailure=yes".to_string(),
            "-o".to_string(),
            "ServerAliveInterval=10".to_string(),
            "-o".to_string(),
            "ServerAliveCountMax=3".to_string(),
            "-L".to_string(),
            forward_spec,
        ];
        if let Some(port) = target.port() {
            args.push("-p".to_string());
            args.push(port.to_string());
        }
        args.push("--".to_string());
        args.push(target.ssh_destination());
        args
    }

    async fn probe_remote_socket(&self, target: &RemoteTarget) -> Result<PathBuf, RemoteError> {
        let destination = target.ssh_destination();
        let probe_args = Self::build_probe_args(target, self.probe_timeout);

        let mut cmd = TokioCommand::new(&self.ssh_bin);
        cmd.args(&probe_args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let mut child = cmd.spawn().map_err(|err| {
            RemoteError::SshFailed(format!(
                "failed to execute {}: {err}",
                self.ssh_bin.display()
            ))
        })?;

        let mut stdout_task = child
            .stdout
            .take()
            .map(|r| AbortOnDrop::new(tokio::spawn(read_bounded(r, MAX_CAPTURE_BYTES))));
        let mut stderr_task = child
            .stderr
            .take()
            .map(|r| AbortOnDrop::new(tokio::spawn(read_bounded(r, MAX_CAPTURE_BYTES))));

        let status = match tokio::time::timeout(self.probe_timeout, child.wait()).await {
            Ok(Ok(status)) => status,
            Ok(Err(err)) => {
                return Err(RemoteError::Io(err));
            }
            Err(_) => {
                terminate_and_reap(&mut child).await;
                return Err(RemoteError::TunnelTimeout(format!(
                    "timed out probing remote daemon on {destination} after {:.1}s",
                    self.probe_timeout.as_secs_f64()
                )));
            }
        };

        let (stdout, stderr) = tokio::join!(
            await_bounded_output(stdout_task.take().and_then(AbortOnDrop::take)),
            await_bounded_output(stderr_task.take().and_then(AbortOnDrop::take))
        );

        if status.code() == Some(255) {
            return Err(RemoteError::SshFailed(format_ssh_255_error(
                &destination,
                &stderr,
            )));
        }

        let lower_stderr = stderr.to_ascii_lowercase();
        if status.code() == Some(127)
            || (!status.success() && lower_stderr.contains("command not found"))
        {
            let detail = if stderr.is_empty() {
                format!("remote command exited with status {status}")
            } else {
                stderr
            };
            return Err(RemoteError::SshFailed(format!(
                "'grein' not found on remote host {destination}: {detail}"
            )));
        }

        let status_display = status.to_string();
        decode_remote_status_socket(&RemoteProbeOutput {
            stdout: &stdout,
            exit_success: status.success(),
            status_display: &status_display,
            stderr: &stderr,
            destination: &destination,
        })
    }
}

pub(super) struct RemoteProbeOutput<'a> {
    pub(super) stdout: &'a str,
    pub(super) exit_success: bool,
    pub(super) status_display: &'a str,
    pub(super) stderr: &'a str,
    pub(super) destination: &'a str,
}

pub(super) fn decode_remote_status_socket(
    probe: &RemoteProbeOutput<'_>,
) -> Result<PathBuf, RemoteError> {
    match serde_json::from_str::<DaemonStatusOutput>(probe.stdout.trim()) {
        Ok(daemon_status) => {
            if !probe.exit_success || !daemon_status.running || !daemon_status.socket_reachable {
                let detail = if !daemon_status.running {
                    Some("daemon reported running=false".to_string())
                } else if !daemon_status.socket_reachable {
                    Some("daemon socket is not reachable".to_string())
                } else if !probe.stderr.is_empty() {
                    Some(probe.stderr.to_string())
                } else {
                    Some(format!("probe exited with status {}", probe.status_display))
                };
                return Err(RemoteError::DaemonNotRunning {
                    host: probe.destination.to_string(),
                    detail,
                });
            }

            let raw_path = daemon_status.socket_path.to_str().ok_or_else(|| {
                RemoteError::SocketPathInvalid(
                    "remote daemon reported a non-UTF-8 socket path".to_string(),
                )
            })?;
            validate_remote_socket_path(raw_path)
        }
        Err(parse_err) => {
            if !probe.exit_success {
                let detail = if probe.stderr.is_empty() {
                    format!("ssh exited with status {}", probe.status_display)
                } else {
                    probe.stderr.to_string()
                };
                return Err(RemoteError::SshFailed(detail));
            }

            Err(RemoteError::DaemonNotRunning {
                host: probe.destination.to_string(),
                detail: Some(format!("invalid status JSON: {parse_err}")),
            })
        }
    }
}

#[async_trait]
impl RemoteTransportPort for SshSocketForwardProvider {
    async fn open_tunnel(
        &self,
        target: &RemoteTarget,
    ) -> Result<Box<dyn RemoteTunnelHandle>, RemoteError> {
        target.validate()?;
        let destination = target.ssh_destination();
        let remote_socket = match target.remote_socket() {
            Some(path) => path.to_path_buf(),
            None => self.probe_remote_socket(target).await?,
        };

        let (temp_dir, local_socket) = tokio::task::spawn_blocking(create_private_socket_dir)
            .await
            .map_err(|err| RemoteError::Io(std::io::Error::other(err)))??;

        let tunnel_args =
            Self::build_tunnel_args(target, &local_socket, &remote_socket, self.connect_timeout);

        let mut cmd = TokioCommand::new(&self.ssh_bin);
        cmd.args(&tunnel_args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let mut child = cmd.spawn().map_err(|err| {
            RemoteError::SshFailed(format!(
                "failed to execute {}: {err}",
                self.ssh_bin.display()
            ))
        })?;

        let mut stderr_task = child
            .stderr
            .take()
            .map(|r| AbortOnDrop::new(tokio::spawn(read_bounded(r, MAX_CAPTURE_BYTES))));

        let deadline = Instant::now() + self.connect_timeout;
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    let stderr =
                        await_bounded_output(stderr_task.take().and_then(AbortOnDrop::take)).await;
                    let detail = if status.code() == Some(255) {
                        format_ssh_255_error(&destination, &stderr)
                    } else if stderr.is_empty() {
                        format!("ssh tunnel exited early with status {status}")
                    } else {
                        stderr
                    };
                    return Err(RemoteError::SshFailed(detail));
                }
                Err(err) => {
                    return Err(RemoteError::Io(err));
                }
                Ok(None) => {}
            }

            if is_socket_ready(&local_socket).await {
                let handle = SshTunnelGuard {
                    host: destination,
                    local_socket,
                    state: Arc::new(Mutex::new(Some(TunnelInner {
                        child,
                        stderr_task: stderr_task.take().and_then(AbortOnDrop::take),
                        _temp_dir: temp_dir,
                    }))),
                };
                return Ok(Box::new(handle));
            }

            if Instant::now() >= deadline {
                terminate_and_reap(&mut child).await;
                let stderr =
                    await_bounded_output(stderr_task.take().and_then(AbortOnDrop::take)).await;
                let base = format!(
                    "local socket {} not ready after {:.1}s",
                    local_socket.display(),
                    self.connect_timeout.as_secs_f64()
                );
                let msg = if stderr.is_empty() {
                    base
                } else {
                    format!("{base}: {stderr}")
                };
                return Err(RemoteError::TunnelTimeout(msg));
            }

            tokio::time::sleep(POLL_INTERVAL).await;
        }
    }
}

struct TunnelInner {
    child: Child,
    stderr_task: Option<JoinHandle<String>>,
    _temp_dir: TempDir,
}

struct SshTunnelGuard {
    host: String,
    local_socket: PathBuf,
    state: Arc<Mutex<Option<TunnelInner>>>,
}

#[async_trait]
impl RemoteTunnelHandle for SshTunnelGuard {
    fn local_socket_path(&self) -> &Path {
        &self.local_socket
    }

    fn host(&self) -> &str {
        &self.host
    }

    fn is_alive(&mut self) -> bool {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        match guard.as_mut() {
            Some(inner) => matches!(inner.child.try_wait(), Ok(None)),
            None => false,
        }
    }

    async fn shutdown(&mut self) {
        let taken = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.take()
        };
        if let Some(mut inner) = taken {
            abort_task(inner.stderr_task.take());
            terminate_and_reap(&mut inner.child).await;
            drop(inner._temp_dir);
        }
    }
}

impl Drop for SshTunnelGuard {
    fn drop(&mut self) {
        let taken = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.take()
        };
        let Some(mut inner) = taken else {
            return;
        };
        abort_task(inner.stderr_task.take());

        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                terminate_and_reap(&mut inner.child).await;
                drop(inner._temp_dir);
            });
        } else {
            terminate_child_sync(&mut inner.child);
            drop(inner._temp_dir);
        }
    }
}

fn create_private_socket_dir() -> Result<(TempDir, PathBuf), RemoteError> {
    let temp_dir = tempfile::Builder::new().prefix("gr-").tempdir_in("/tmp")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(temp_dir.path(), std::fs::Permissions::from_mode(0o700))?;
    }
    let local_socket = temp_dir.path().join("s.sock");
    Ok((temp_dir, local_socket))
}

async fn is_socket_ready(path: &Path) -> bool {
    let Ok(meta) = tokio::fs::symlink_metadata(path).await else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileTypeExt;
        meta.file_type().is_socket()
    }
    #[cfg(not(unix))]
    {
        meta.file_type().is_file()
    }
}

async fn read_bounded<R: AsyncRead + Unpin>(mut reader: R, limit: usize) -> String {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    while let Ok(n) = reader.read(&mut chunk).await {
        if n == 0 {
            break;
        }
        if buf.len() < limit {
            let take = (limit - buf.len()).min(n);
            buf.extend_from_slice(&chunk[..take]);
        }
    }
    String::from_utf8_lossy(&buf).trim().to_string()
}

struct AbortOnDrop(Option<JoinHandle<String>>);

impl AbortOnDrop {
    fn new(handle: JoinHandle<String>) -> Self {
        Self(Some(handle))
    }

    fn take(mut self) -> Option<JoinHandle<String>> {
        self.0.take()
    }
}

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        if let Some(handle) = self.0.take() {
            handle.abort();
        }
    }
}

fn format_ssh_255_error(host: &str, stderr: &str) -> String {
    let detail = if stderr.is_empty() {
        "ssh exited with status 255".to_string()
    } else {
        stderr.to_string()
    };
    let lower = detail.to_ascii_lowercase();
    if lower.contains("permission denied")
        || lower.contains("publickey")
        || lower.contains("authentication")
    {
        format!("{detail} (Ensure SSH key auth or ssh-agent is configured for {host}.)")
    } else {
        detail
    }
}

fn abort_task(task: Option<JoinHandle<String>>) {
    if let Some(handle) = task {
        handle.abort();
    }
}

async fn await_bounded_output(task: Option<JoinHandle<String>>) -> String {
    struct AbortHandleOnDrop(Option<tokio::task::AbortHandle>);
    impl Drop for AbortHandleOnDrop {
        fn drop(&mut self) {
            if let Some(handle) = self.0.take() {
                handle.abort();
            }
        }
    }

    let Some(handle) = task else {
        return String::new();
    };
    let mut guard = AbortHandleOnDrop(Some(handle.abort_handle()));
    match tokio::time::timeout(STDERR_WAIT_TIMEOUT, handle).await {
        Ok(Ok(text)) => {
            guard.0 = None;
            text
        }
        Ok(Err(_)) => {
            guard.0 = None;
            String::new()
        }
        Err(_) => String::new(),
    }
}

#[cfg(unix)]
fn send_sigterm(pid: u32) {
    if let Ok(raw_pid) = i32::try_from(pid) {
        if raw_pid > 0 {
            // SAFETY: raw_pid is a positive child PID owned by this process and not yet reaped.
            let _ = unsafe { libc::kill(raw_pid, libc::SIGTERM) };
        }
    }
}

#[cfg(not(unix))]
fn send_sigterm(_pid: u32) {}

async fn terminate_and_reap(child: &mut Child) {
    if matches!(child.try_wait(), Ok(Some(_))) {
        return;
    }
    if let Some(pid) = child.id() {
        send_sigterm(pid);
    }
    if matches!(
        tokio::time::timeout(CHILD_SHUTDOWN_TIMEOUT, child.wait()).await,
        Ok(Ok(_)) | Ok(Err(_))
    ) {
        return;
    }
    let _ = child.start_kill();
    let _ = child.wait().await;
}

fn terminate_child_sync(child: &mut Child) {
    if matches!(child.try_wait(), Ok(Some(_))) {
        return;
    }
    if let Some(pid) = child.id() {
        send_sigterm(pid);
    }
    let deadline = std::time::Instant::now() + CHILD_SHUTDOWN_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(_)) | Err(_) => return,
            Ok(None) if std::time::Instant::now() >= deadline => break,
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
        }
    }
    let _ = child.start_kill();
    let kill_deadline = std::time::Instant::now() + CHILD_SHUTDOWN_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(_)) | Err(_) => return,
            Ok(None) if std::time::Instant::now() >= kill_deadline => return,
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
        }
    }
}
