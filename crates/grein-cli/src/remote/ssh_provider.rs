use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, Command as StdCommand, Stdio};
use std::sync::{mpsc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use tempfile::TempDir;
use tokio::net::UnixStream;
use tokio::process::Command as TokioCommand;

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
const MAX_STDERR_BYTES: usize = 64 * 1024;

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

    async fn probe_remote_socket(&self, host: &str) -> Result<PathBuf, RemoteError> {
        let mut cmd = TokioCommand::new(&self.ssh_bin);
        cmd.args([
            "-o",
            "BatchMode=no",
            "--",
            host,
            "grein",
            "daemon",
            "status",
            "--json",
        ])
        .stdin(Stdio::inherit())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

        let child = cmd.spawn().map_err(|err| {
            RemoteError::SshFailed(format!(
                "failed to execute {}: {err}",
                self.ssh_bin.display()
            ))
        })?;

        let output = tokio::time::timeout(self.probe_timeout, child.wait_with_output())
            .await
            .map_err(|_| {
                RemoteError::TunnelTimeout(format!(
                    "timed out probing remote daemon on {host} after {:.1}s",
                    self.probe_timeout.as_secs_f64()
                ))
            })??;

        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();

        match serde_json::from_str::<DaemonStatusOutput>(stdout.trim()) {
            Ok(status) => {
                if !output.status.success() || !status.running || !status.socket_reachable {
                    let detail = if !status.running {
                        Some("daemon reported running=false".to_string())
                    } else if !status.socket_reachable {
                        Some("daemon socket is not reachable".to_string())
                    } else if !stderr.is_empty() {
                        Some(stderr)
                    } else {
                        Some(format!("probe exited with status {}", output.status))
                    };
                    return Err(RemoteError::DaemonNotRunning {
                        host: host.to_string(),
                        detail,
                    });
                }

                let raw_path = status.socket_path.to_str().ok_or_else(|| {
                    RemoteError::SocketPathInvalid(
                        "remote daemon reported a non-UTF-8 socket path".to_string(),
                    )
                })?;
                validate_remote_socket_path(raw_path)
            }
            Err(parse_err) => {
                if !output.status.success() {
                    let lower = stderr.to_ascii_lowercase();
                    if lower.contains("command not found") || lower.contains("grein") {
                        let detail = (!stderr.is_empty()).then_some(stderr);
                        return Err(RemoteError::DaemonNotRunning {
                            host: host.to_string(),
                            detail,
                        });
                    }
                    let detail = if stderr.is_empty() {
                        format!("ssh exited with status {}", output.status)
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

        let (temp_dir, local_socket) = create_private_socket_dir()?;
        let forward_spec = format!("{}:{}", local_socket.display(), remote_socket.display());

        let mut child = StdCommand::new(&self.ssh_bin)
            .args([
                "-N",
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
            .stdin(Stdio::inherit())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|err| {
                RemoteError::SshFailed(format!(
                    "failed to execute {}: {err}",
                    self.ssh_bin.display()
                ))
            })?;

        let stderr_rx = spawn_stderr_collector(child.stderr.take());
        let guard = SshTunnelGuard {
            host: target.host().to_string(),
            local_socket: local_socket.clone(),
            child: Mutex::new(child),
            _temp_dir: temp_dir,
        };

        let deadline = Instant::now() + self.connect_timeout;
        loop {
            let exited = {
                let mut locked = guard.child.lock().unwrap_or_else(|e| e.into_inner());
                locked.try_wait()?
            };
            if let Some(status) = exited {
                let stderr = collect_stderr(stderr_rx.as_ref());
                let detail = if stderr.is_empty() {
                    format!("ssh tunnel exited early with status {status}")
                } else {
                    stderr
                };
                return Err(RemoteError::SshFailed(detail));
            }

            if UnixStream::connect(&local_socket).await.is_ok() {
                return Ok(Box::new(guard));
            }

            if Instant::now() >= deadline {
                drop(guard);
                let stderr = collect_stderr(stderr_rx.as_ref());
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

struct SshTunnelGuard {
    host: String,
    local_socket: PathBuf,
    child: Mutex<Child>,
    _temp_dir: TempDir,
}

impl RemoteTunnelHandle for SshTunnelGuard {
    fn local_socket_path(&self) -> &Path {
        &self.local_socket
    }

    fn host(&self) -> &str {
        &self.host
    }

    fn is_alive(&mut self) -> bool {
        let mut child = self.child.lock().unwrap_or_else(|e| e.into_inner());
        matches!(child.try_wait(), Ok(None))
    }
}

impl Drop for SshTunnelGuard {
    fn drop(&mut self) {
        let mut child = self.child.lock().unwrap_or_else(|e| e.into_inner());
        terminate_child(&mut child);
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

fn spawn_stderr_collector(stderr: Option<ChildStderr>) -> Option<mpsc::Receiver<String>> {
    let mut err = stderr?;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        while let Ok(n) = err.read(&mut chunk) {
            if n == 0 {
                break;
            }
            if buf.len() < MAX_STDERR_BYTES {
                let take = (MAX_STDERR_BYTES - buf.len()).min(n);
                buf.extend_from_slice(&chunk[..take]);
            }
        }
        let _ = tx.send(String::from_utf8_lossy(&buf).trim().to_string());
    });
    Some(rx)
}

fn collect_stderr(rx: Option<&mpsc::Receiver<String>>) -> String {
    match rx {
        Some(rx) => rx.recv_timeout(STDERR_WAIT_TIMEOUT).unwrap_or_default(),
        None => String::new(),
    }
}

fn terminate_child(child: &mut Child) {
    if matches!(child.try_wait(), Ok(Some(_))) {
        return;
    }
    let _ = child.kill();
    let deadline = Instant::now() + CHILD_SHUTDOWN_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(_)) | Err(_) => return,
            Ok(None) => {
                if Instant::now() >= deadline {
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }
}
