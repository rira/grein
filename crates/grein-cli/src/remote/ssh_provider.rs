use std::io::IsTerminal;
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

    async fn probe_remote_socket(&self, host: &str) -> Result<PathBuf, RemoteError> {
        let interactive = std::io::stdin().is_terminal();
        let batch_opt = if interactive {
            "BatchMode=no"
        } else {
            "BatchMode=yes"
        };
        let connect_opt = Self::connect_timeout_opt(self.probe_timeout);

        let mut cmd = TokioCommand::new(&self.ssh_bin);
        cmd.args([
            "-T",
            "-o",
            batch_opt,
            "-o",
            &connect_opt,
            "-o",
            "RequestTTY=no",
            "-o",
            "ClearAllForwardings=yes",
            "--",
            host,
            "grein",
            "daemon",
            "status",
            "--json",
        ])
        .stdin(if interactive {
            Stdio::inherit()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

        let mut child = cmd.spawn().map_err(|err| {
            RemoteError::SshFailed(format!(
                "failed to execute {}: {err}",
                self.ssh_bin.display()
            ))
        })?;

        let stdout_task = child
            .stdout
            .take()
            .map(|r| tokio::spawn(read_bounded(r, MAX_CAPTURE_BYTES)));
        let stderr_task = child
            .stderr
            .take()
            .map(|r| tokio::spawn(read_bounded(r, MAX_CAPTURE_BYTES)));

        let status = match tokio::time::timeout(self.probe_timeout, child.wait()).await {
            Ok(Ok(status)) => status,
            Ok(Err(err)) => {
                abort_task(stdout_task);
                abort_task(stderr_task);
                return Err(RemoteError::Io(err));
            }
            Err(_) => {
                terminate_and_reap(&mut child).await;
                abort_task(stdout_task);
                abort_task(stderr_task);
                return Err(RemoteError::TunnelTimeout(format!(
                    "timed out probing remote daemon on {host} after {:.1}s",
                    self.probe_timeout.as_secs_f64()
                )));
            }
        };

        let stdout = await_bounded_output(stdout_task).await;
        let stderr = await_bounded_output(stderr_task).await;

        if status.code() == Some(255) {
            let detail = if stderr.is_empty() {
                "ssh exited with status 255".to_string()
            } else {
                stderr
            };
            return Err(RemoteError::SshFailed(detail));
        }

        let lower_stderr = stderr.to_ascii_lowercase();
        if status.code() == Some(127) || lower_stderr.contains("command not found") {
            let detail = if stderr.is_empty() {
                format!("remote command exited with status {status}")
            } else {
                stderr
            };
            return Err(RemoteError::SshFailed(format!(
                "'grein' not found on remote host {host}: {detail}"
            )));
        }

        match serde_json::from_str::<DaemonStatusOutput>(stdout.trim()) {
            Ok(daemon_status) => {
                if !status.success() || !daemon_status.running || !daemon_status.socket_reachable {
                    let detail = if !daemon_status.running {
                        Some("daemon reported running=false".to_string())
                    } else if !daemon_status.socket_reachable {
                        Some("daemon socket is not reachable".to_string())
                    } else if !stderr.is_empty() {
                        Some(stderr)
                    } else {
                        Some(format!("probe exited with status {status}"))
                    };
                    return Err(RemoteError::DaemonNotRunning {
                        host: host.to_string(),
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
                if !status.success() {
                    let detail = if stderr.is_empty() {
                        format!("ssh exited with status {status}")
                    } else {
                        stderr
                    };
                    return Err(RemoteError::SshFailed(detail));
                }

                Err(RemoteError::DaemonNotRunning {
                    host: host.to_string(),
                    detail: Some(format!("invalid status JSON: {parse_err}")),
                })
            }
        }
    }
}

#[async_trait]
impl RemoteTransportPort for SshSocketForwardProvider {
    async fn open_tunnel(
        &self,
        target: &RemoteTarget,
    ) -> Result<Box<dyn RemoteTunnelHandle>, RemoteError> {
        let remote_socket = match target.remote_socket() {
            Some(path) => path.to_path_buf(),
            None => self.probe_remote_socket(target.host()).await?,
        };

        let (temp_dir, local_socket) = tokio::task::spawn_blocking(create_private_socket_dir)
            .await
            .map_err(|err| RemoteError::Io(std::io::Error::other(err)))??;

        let forward_spec = format!("{}:{}", local_socket.display(), remote_socket.display());
        let connect_opt = Self::connect_timeout_opt(self.connect_timeout);
        let batch_opt = if std::io::stdin().is_terminal() {
            "BatchMode=no"
        } else {
            "BatchMode=yes"
        };

        let mut cmd = TokioCommand::new(&self.ssh_bin);
        cmd.args([
            "-N",
            "-o",
            batch_opt,
            "-o",
            &connect_opt,
            "-o",
            "ExitOnForwardFailure=yes",
            "-o",
            "ServerAliveInterval=10",
            "-o",
            "ServerAliveCountMax=3",
            "-L",
            &forward_spec,
            "--",
            target.host(),
        ])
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

        let stderr_task = child
            .stderr
            .take()
            .map(|r| tokio::spawn(read_bounded(r, MAX_CAPTURE_BYTES)));

        let deadline = Instant::now() + self.connect_timeout;
        loop {
            if let Some(status) = child.try_wait()? {
                let stderr = await_bounded_output(stderr_task).await;
                let detail = if stderr.is_empty() {
                    format!("ssh tunnel exited early with status {status}")
                } else {
                    stderr
                };
                return Err(RemoteError::SshFailed(detail));
            }

            if is_socket_ready(&local_socket).await {
                let handle = SshTunnelGuard {
                    host: target.host().to_string(),
                    local_socket,
                    state: Arc::new(Mutex::new(Some(TunnelInner {
                        child,
                        stderr_task,
                        _temp_dir: temp_dir,
                    }))),
                };
                return Ok(Box::new(handle));
            }

            if Instant::now() >= deadline {
                terminate_and_reap(&mut child).await;
                let stderr = await_bounded_output(stderr_task).await;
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
            let _ = std::thread::Builder::new()
                .name("grein-ssh-reaper".to_string())
                .spawn(move || {
                    terminate_child_sync(&mut inner.child);
                    drop(inner._temp_dir);
                });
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

fn abort_task(task: Option<JoinHandle<String>>) {
    if let Some(handle) = task {
        handle.abort();
    }
}

async fn await_bounded_output(task: Option<JoinHandle<String>>) -> String {
    let Some(handle) = task else {
        return String::new();
    };
    let abort_handle = handle.abort_handle();
    match tokio::time::timeout(STDERR_WAIT_TIMEOUT, handle).await {
        Ok(Ok(text)) => text,
        Ok(Err(_)) => String::new(),
        Err(_) => {
            abort_handle.abort();
            String::new()
        }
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
