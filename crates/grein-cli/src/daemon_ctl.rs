use std::io;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::daemon::pid_path_for_socket;

const STOP_TIMEOUT: Duration = Duration::from_secs(5);
const STOP_POLL_INTERVAL: Duration = Duration::from_millis(20);

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DaemonStatusOutput {
    pub running: bool,
    pub pid: Option<u32>,
    pub pid_alive: bool,
    pub socket_path: PathBuf,
    pub pid_path: PathBuf,
    pub socket_exists: bool,
    pub socket_reachable: bool,
    pub stale: bool,
}

pub fn read_pid_file(pid_path: &Path) -> Option<u32> {
    let raw = std::fs::read_to_string(pid_path).ok()?;
    let pid = raw.trim().parse::<u32>().ok()?;
    (pid > 0).then_some(pid)
}

#[cfg(target_os = "linux")]
fn is_linux_zombie(pid: u32) -> bool {
    let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
        return false;
    };
    let Some(close_paren) = stat.rfind(')') else {
        return false;
    };
    let rest = stat[close_paren + 1..].trim_start();
    matches!(rest.chars().next(), Some('Z' | 'X'))
}

#[cfg(not(target_os = "linux"))]
fn is_linux_zombie(_pid: u32) -> bool {
    false
}

pub fn is_pid_alive(pid: u32) -> bool {
    if pid == 0 || is_linux_zombie(pid) {
        return false;
    }
    Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn send_sigterm(pid: u32) -> io::Result<()> {
    let status = Command::new("kill")
        .args(["-TERM", &pid.to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "failed to send SIGTERM to pid {pid} (exit {status})"
        )))
    }
}

pub fn collect_daemon_status(socket_path: &Path) -> DaemonStatusOutput {
    let pid_path = pid_path_for_socket(socket_path);
    let pid = read_pid_file(&pid_path);
    let pid_alive = pid.is_some_and(is_pid_alive);
    let socket_exists = socket_path.exists();
    let socket_reachable = socket_exists && UnixStream::connect(socket_path).is_ok();
    let running = socket_reachable || pid_alive;
    let stale = !running && (socket_exists || pid_path.exists());
    DaemonStatusOutput {
        running,
        pid,
        pid_alive,
        socket_path: socket_path.to_path_buf(),
        pid_path,
        socket_exists,
        socket_reachable,
        stale,
    }
}

pub fn handle_daemon_status(
    socket_path: &Path,
    json: bool,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let status = collect_daemon_status(socket_path);
    if json {
        println!("{}", serde_json::to_string_pretty(&status)?);
    } else {
        println!("Running:           {}", status.running);
        println!(
            "PID:               {}",
            status
                .pid
                .map(|p| p.to_string())
                .unwrap_or_else(|| "none".to_string())
        );
        println!("PID Alive:         {}", status.pid_alive);
        println!("Socket Path:       {}", status.socket_path.display());
        println!("Socket Reachable:  {}", status.socket_reachable);
        println!("PID File:          {}", status.pid_path.display());
        if status.stale {
            println!("Stale Artifacts:   true");
        }
    }
    Ok(())
}

fn cleanup_stale_socket(socket_path: &Path) {
    if socket_path.exists() && UnixStream::connect(socket_path).is_err() {
        let _ = std::fs::remove_file(socket_path);
    }
}

pub async fn stop_daemon(
    socket_path: &Path,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let pid_path = pid_path_for_socket(socket_path);
    if !pid_path.exists() {
        if socket_path.exists() {
            if UnixStream::connect(socket_path).is_ok() {
                return Err(io::Error::other(format!(
                    "daemon socket {} is reachable, but PID file {} is missing",
                    socket_path.display(),
                    pid_path.display()
                ))
                .into());
            }
            let _ = std::fs::remove_file(socket_path);
            println!(
                "Removed stale daemon socket {}.",
                socket_path.display()
            );
            return Ok(());
        }
        println!("Daemon is not running.");
        return Ok(());
    }

    let Some(pid) = read_pid_file(&pid_path) else {
        let _ = std::fs::remove_file(&pid_path);
        cleanup_stale_socket(socket_path);
        println!("Removed invalid daemon PID file.");
        return Ok(());
    };

    if !is_pid_alive(pid) {
        let _ = std::fs::remove_file(&pid_path);
        cleanup_stale_socket(socket_path);
        println!("Cleaned up stale daemon PID file (pid {pid} not running).");
        return Ok(());
    }

    send_sigterm(pid)?;
    let deadline = Instant::now() + STOP_TIMEOUT;
    loop {
        let exited = !is_pid_alive(pid)
            || (!pid_path.exists() && UnixStream::connect(socket_path).is_err());
        if exited {
            break;
        }
        if Instant::now() >= deadline {
            return Err(io::Error::other(format!(
                "timed out waiting for daemon pid {pid} to exit"
            ))
            .into());
        }
        tokio::time::sleep(STOP_POLL_INTERVAL).await;
    }

    if pid_path.exists() {
        let _ = std::fs::remove_file(&pid_path);
    }
    cleanup_stale_socket(socket_path);
    println!("Stopped grein daemon (pid {pid}).");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collect_daemon_status_uses_global_socket_and_pid_paths() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _xdg = crate::test_env::isolate_xdg_blocking(temp.path());

        let socket_path = crate::daemon::default_socket_path();
        let status = collect_daemon_status(&socket_path);
        assert_eq!(socket_path.file_name().and_then(|n| n.to_str()), Some("daemon.sock"));
        assert_eq!(
            status.pid_path,
            socket_path.with_extension("pid")
        );
        assert!(!status.running);
        assert!(!status.stale);
    }
}
