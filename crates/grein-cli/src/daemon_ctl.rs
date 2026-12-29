use std::io;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
#[cfg(all(unix, not(target_os = "linux")))]
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::daemon::pid_path_for_socket;

const STOP_TIMEOUT: Duration = Duration::from_secs(5);
const STOP_POLL_INTERVAL: Duration = Duration::from_millis(20);
const SOCKET_CONNECT_TIMEOUT: Duration = Duration::from_secs(2);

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
    use std::io::Read;
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = opts.open(pid_path).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = file.metadata().ok()?;
        if !meta.is_file() || meta.uid() != current_euid() {
            return None;
        }
    }
    let mut raw = String::new();
    file.take(64).read_to_string(&mut raw).ok()?;
    let pid = raw.trim().parse::<u32>().ok()?;
    (pid > 0).then_some(pid)
}

pub(crate) fn write_pid_file(pid_path: &Path, pid: u32) -> std::io::Result<()> {
    use std::io::Write;
    #[cfg(unix)]
    match std::fs::symlink_metadata(pid_path) {
        Ok(meta) => {
            use std::os::unix::fs::MetadataExt;
            if meta.file_type().is_symlink() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    format!("refusing symlink pid path {}", pid_path.display()),
                ));
            }
            if !meta.is_file() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    format!("pid path {} is not a regular file", pid_path.display()),
                ));
            }
            let expected_uid = current_euid();
            if meta.uid() != expected_uid {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    format!(
                        "pid file {} is owned by uid {}, expected {}",
                        pid_path.display(),
                        meta.uid(),
                        expected_uid
                    ),
                ));
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(err),
    }
    let parent = pid_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut tmp = tempfile::Builder::new()
        .prefix(".pid.")
        .rand_bytes(6)
        .tempfile_in(parent)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tmp.as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    writeln!(tmp.as_file_mut(), "{pid}")?;
    tmp.persist(pid_path).map_err(|err| err.error)?;
    Ok(())
}

fn name_matches_grein(candidate: &str) -> bool {
    let trimmed = candidate.trim();
    let base = Path::new(trimmed)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(trimmed);
    matches!(base, "grein" | ".grein-wrapped")
}

#[cfg(target_os = "linux")]
fn is_grein_process(pid: u32) -> bool {
    if let Ok(comm) = std::fs::read_to_string(format!("/proc/{pid}/comm")) {
        if name_matches_grein(&comm) {
            return true;
        }
    }
    if let Ok(cmdline) = std::fs::read(format!("/proc/{pid}/cmdline")) {
        if let Some(first) = cmdline.split(|&b| b == 0).next() {
            if let Ok(arg0) = std::str::from_utf8(first) {
                if !arg0.is_empty() && name_matches_grein(arg0) {
                    return true;
                }
            }
        }
    }
    if let Ok(exe) = std::fs::read_link(format!("/proc/{pid}/exe")) {
        if let Some(s) = exe.to_str() {
            if name_matches_grein(s) {
                return true;
            }
        }
    }
    false
}

#[cfg(all(unix, not(target_os = "linux")))]
fn is_grein_process(pid: u32) -> bool {
    let Ok(output) = Command::new("ps")
        .args(["-o", "comm=", "-p", &pid.to_string()])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    else {
        return false;
    };
    output.status.success() && name_matches_grein(&String::from_utf8_lossy(&output.stdout))
}

#[cfg(not(unix))]
fn is_grein_process(_pid: u32) -> bool {
    false
}

#[cfg(any(target_os = "linux", test))]
fn is_linux_proc_stat_zombie(stat: &str) -> bool {
    let Some(close_paren) = stat.rfind(')') else {
        return false;
    };
    let rest = stat[close_paren + 1..].trim_start();
    matches!(rest.chars().next(), Some('Z' | 'X'))
}

#[cfg(any(all(unix, not(target_os = "linux")), test))]
fn is_ps_stat_zombie(stat: &str) -> bool {
    stat.trim_start().starts_with('Z')
}

#[cfg(target_os = "linux")]
fn is_zombie_pid(pid: u32) -> bool {
    let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
        return false;
    };
    is_linux_proc_stat_zombie(&stat)
}

#[cfg(all(unix, not(target_os = "linux")))]
fn is_zombie_pid(pid: u32) -> bool {
    let Ok(output) = Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    else {
        return false;
    };
    output.status.success() && is_ps_stat_zombie(&String::from_utf8_lossy(&output.stdout))
}

#[cfg(not(unix))]
fn is_zombie_pid(_pid: u32) -> bool {
    false
}

pub(crate) trait ProcessControlPort: Send + Sync {
    fn current_euid(&self) -> u32;
    fn is_pid_alive(&self, pid: u32) -> bool;
    fn terminate(&self, pid: u32) -> io::Result<()>;
    fn detach_session(&self) -> io::Result<()>;
}

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct LibcProcessControl;

impl ProcessControlPort for LibcProcessControl {
    fn current_euid(&self) -> u32 {
        #[cfg(unix)]
        {
            // SAFETY: `geteuid` has no preconditions and cannot fail.
            unsafe { libc::geteuid() as u32 }
        }
        #[cfg(not(unix))]
        {
            0
        }
    }

    fn is_pid_alive(&self, pid: u32) -> bool {
        if pid == 0 || is_zombie_pid(pid) {
            return false;
        }
        #[cfg(unix)]
        {
            let Ok(raw_pid) = libc::pid_t::try_from(pid) else {
                return false;
            };
            if raw_pid <= 0 {
                return false;
            }
            // SAFETY: `raw_pid > 0` targets a single process with null signal `0` for existence check.
            unsafe { libc::kill(raw_pid, 0) == 0 }
        }
        #[cfg(not(unix))]
        {
            let _ = pid;
            false
        }
    }

    fn terminate(&self, pid: u32) -> io::Result<()> {
        #[cfg(unix)]
        {
            let raw_pid = libc::pid_t::try_from(pid)
                .ok()
                .filter(|&p| p > 0)
                .ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidInput, format!("invalid pid {pid}"))
                })?;
            // SAFETY: `raw_pid > 0` sends `SIGTERM` to a single target process.
            let rc = unsafe { libc::kill(raw_pid, libc::SIGTERM) };
            if rc == 0 {
                Ok(())
            } else {
                let err = io::Error::last_os_error();
                Err(io::Error::new(
                    err.kind(),
                    format!("failed to send SIGTERM to pid {pid}: {err}"),
                ))
            }
        }
        #[cfg(not(unix))]
        {
            let _ = pid;
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "process signaling is only supported on Unix",
            ))
        }
    }

    fn detach_session(&self) -> io::Result<()> {
        #[cfg(unix)]
        {
            // SAFETY: `setsid` is async-signal-safe per POSIX.1-2008 and detaches into a new session.
            if unsafe { libc::setsid() } == -1 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }
        #[cfg(not(unix))]
        {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "session detachment is only supported on Unix",
            ))
        }
    }
}

pub(crate) fn current_euid() -> u32 {
    LibcProcessControl.current_euid()
}

pub(crate) fn detach_session() -> io::Result<()> {
    LibcProcessControl.detach_session()
}

#[cfg(test)]
pub(crate) fn terminate_pid(pid: u32) -> io::Result<()> {
    LibcProcessControl.terminate(pid)
}

pub fn is_pid_alive(pid: u32) -> bool {
    LibcProcessControl.is_pid_alive(pid)
}

fn send_sigterm(pid: u32) -> io::Result<()> {
    LibcProcessControl.terminate(pid)
}

#[cfg(unix)]
pub(crate) fn verify_peer_euid(stream: &tokio::net::UnixStream) -> io::Result<()> {
    let cred = stream.peer_cred()?;
    let peer_uid = cred.uid();
    let expected_uid = current_euid();
    if peer_uid != expected_uid {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("daemon socket peer uid {peer_uid} does not match current euid {expected_uid}"),
        ));
    }
    Ok(())
}

#[cfg(not(unix))]
pub(crate) fn verify_peer_euid(_stream: &tokio::net::UnixStream) -> io::Result<()> {
    Ok(())
}

fn check_peer_euid(peer_uid: u32) -> io::Result<()> {
    let expected_uid = current_euid();
    if peer_uid != expected_uid {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("daemon socket peer uid {peer_uid} does not match current euid {expected_uid}"),
        ));
    }
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "android"))]
pub(crate) fn verify_peer_euid_std(stream: &UnixStream) -> io::Result<()> {
    use std::os::unix::io::AsRawFd;

    let mut cred = std::mem::MaybeUninit::<libc::ucred>::uninit();
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: `stream.as_raw_fd()` is a live Unix socket fd and `cred`/`len` point to valid writable memory.
    let rc = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            cred.as_mut_ptr().cast(),
            &mut len,
        )
    };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    if len as usize != std::mem::size_of::<libc::ucred>() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unexpected SO_PEERCRED payload size",
        ));
    }
    // SAFETY: `getsockopt(SO_PEERCRED)` succeeded and returned the full `libc::ucred` struct size.
    let cred = unsafe { cred.assume_init() };
    check_peer_euid(cred.uid)
}

#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly"
))]
pub(crate) fn verify_peer_euid_std(stream: &UnixStream) -> io::Result<()> {
    use std::os::unix::io::AsRawFd;

    let mut euid: libc::uid_t = 0;
    let mut egid: libc::gid_t = 0;
    // SAFETY: `stream.as_raw_fd()` is a live Unix socket fd and `euid`/`egid` point to valid writable memory.
    let rc = unsafe { libc::getpeereid(stream.as_raw_fd(), &mut euid, &mut egid) };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    check_peer_euid(euid as u32)
}

#[cfg(not(any(
    target_os = "linux",
    target_os = "android",
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly"
)))]
pub(crate) fn verify_peer_euid_std(_stream: &UnixStream) -> io::Result<()> {
    Ok(())
}

pub(crate) fn is_owned_non_symlink_socket_meta(meta: &std::fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{FileTypeExt, MetadataExt};
        if !meta.file_type().is_socket() || meta.uid() != current_euid() {
            return false;
        }
    }
    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SocketProbe {
    AbsentOrStale,
    LiveSameUid,
    LiveOrUntrusted,
}

#[cfg(unix)]
fn file_identity(meta: &std::fs::Metadata) -> (u64, u64) {
    use std::os::unix::fs::MetadataExt;
    (meta.dev(), meta.ino())
}

#[cfg(not(unix))]
fn file_identity(_meta: &std::fs::Metadata) -> (u64, u64) {
    (0, 0)
}

pub(crate) async fn probe_socket_async(socket_path: &Path) -> SocketProbe {
    let meta = match tokio::fs::symlink_metadata(socket_path).await {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return SocketProbe::AbsentOrStale,
        Err(_) => return SocketProbe::LiveOrUntrusted,
    };
    if !is_owned_non_symlink_socket_meta(&meta) {
        return SocketProbe::LiveOrUntrusted;
    }
    match tokio::time::timeout(
        SOCKET_CONNECT_TIMEOUT,
        tokio::net::UnixStream::connect(socket_path),
    )
    .await
    {
        Ok(Ok(stream)) => {
            if verify_peer_euid(&stream).is_ok() {
                SocketProbe::LiveSameUid
            } else {
                SocketProbe::LiveOrUntrusted
            }
        }
        Ok(Err(err))
            if matches!(
                err.kind(),
                io::ErrorKind::ConnectionRefused | io::ErrorKind::NotFound
            ) =>
        {
            SocketProbe::AbsentOrStale
        }
        Ok(Err(_)) | Err(_) => SocketProbe::LiveOrUntrusted,
    }
}

#[cfg(test)]
pub(crate) async fn is_live_non_symlink_socket_async(socket_path: &Path) -> bool {
    matches!(
        probe_socket_async(socket_path).await,
        SocketProbe::LiveSameUid
    )
}

async fn path_exists_or_symlink_async(path: &Path) -> bool {
    tokio::fs::symlink_metadata(path).await.is_ok()
}

async fn is_symlink_path_async(path: &Path) -> bool {
    tokio::fs::symlink_metadata(path)
        .await
        .is_ok_and(|meta| meta.file_type().is_symlink())
}

pub fn is_live_non_symlink_socket(socket_path: &Path) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(socket_path) else {
        return false;
    };
    if !is_owned_non_symlink_socket_meta(&meta) {
        return false;
    }
    UnixStream::connect(socket_path).is_ok_and(|stream| verify_peer_euid_std(&stream).is_ok())
}

pub fn collect_daemon_status(socket_path: &Path) -> DaemonStatusOutput {
    let pid_path = pid_path_for_socket(socket_path);
    let pid_meta = std::fs::symlink_metadata(&pid_path).ok();
    let pid_exists = pid_meta.is_some();
    let pid = if pid_meta
        .as_ref()
        .is_some_and(|meta| !meta.file_type().is_symlink())
    {
        read_pid_file(&pid_path)
    } else {
        None
    };
    let pid_alive = pid.is_some_and(|p| is_pid_alive(p) && is_grein_process(p));
    let socket_meta = std::fs::symlink_metadata(socket_path).ok();
    let socket_exists = socket_meta.is_some();
    let socket_reachable = is_live_non_symlink_socket(socket_path);
    let running = socket_reachable || pid_alive;
    let stale = !running && (socket_exists || pid_exists);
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

async fn cleanup_stale_socket_async(socket_path: &Path) -> bool {
    let Ok(meta) = tokio::fs::symlink_metadata(socket_path).await else {
        return false;
    };
    if meta.file_type().is_symlink() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if meta.uid() != current_euid() {
                return false;
            }
        }
        return tokio::fs::remove_file(socket_path).await.is_ok();
    }
    if !is_owned_non_symlink_socket_meta(&meta) {
        return false;
    }
    let expected_id = file_identity(&meta);
    match tokio::time::timeout(
        SOCKET_CONNECT_TIMEOUT,
        tokio::net::UnixStream::connect(socket_path),
    )
    .await
    {
        Ok(Err(err))
            if matches!(
                err.kind(),
                io::ErrorKind::ConnectionRefused | io::ErrorKind::NotFound
            ) =>
        {
            let Ok(recheck) = tokio::fs::symlink_metadata(socket_path).await else {
                return false;
            };
            if file_identity(&recheck) != expected_id || !is_owned_non_symlink_socket_meta(&recheck)
            {
                return false;
            }
            tokio::fs::remove_file(socket_path).await.is_ok()
        }
        Ok(Ok(_)) | Ok(Err(_)) | Err(_) => false,
    }
}

async fn remove_pid_if_matches(socket_path: &Path, pid_path: &Path, expected_pid: u32) -> bool {
    let sock = socket_path.to_path_buf();
    let pid_file = pid_path.to_path_buf();
    tokio::task::spawn_blocking(move || {
        let Ok(_guard) = crate::daemon_spawn::acquire_spawn_lock_for_direct_start(&sock) else {
            return false;
        };
        if read_pid_file(&pid_file) == Some(expected_pid) {
            let _ = std::fs::remove_file(&pid_file);
            true
        } else {
            false
        }
    })
    .await
    .unwrap_or(false)
}

pub async fn stop_daemon(
    socket_path: &Path,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let pid_path = pid_path_for_socket(socket_path);
    if !path_exists_or_symlink_async(&pid_path).await {
        match tokio::fs::symlink_metadata(socket_path).await {
            Ok(meta) if meta.file_type().is_symlink() => {
                if cleanup_stale_socket_async(socket_path).await {
                    println!("Removed stale daemon socket {}.", socket_path.display());
                    return Ok(());
                }
                return Err(io::Error::other(format!(
                    "refusing to remove daemon socket {} without confirming it is stale and owned by current user",
                    socket_path.display()
                ))
                .into());
            }
            Ok(_) => match probe_socket_async(socket_path).await {
                SocketProbe::LiveSameUid => {
                    return Err(io::Error::other(format!(
                        "daemon socket {} is reachable, but PID file {} is missing",
                        socket_path.display(),
                        pid_path.display()
                    ))
                    .into());
                }
                SocketProbe::LiveOrUntrusted => {
                    return Err(io::Error::other(format!(
                        "refusing to remove live or untrusted daemon socket {} while PID file {} is missing",
                        socket_path.display(),
                        pid_path.display()
                    ))
                    .into());
                }
                SocketProbe::AbsentOrStale => {
                    if cleanup_stale_socket_async(socket_path).await {
                        println!("Removed stale daemon socket {}.", socket_path.display());
                        return Ok(());
                    }
                    return Err(io::Error::other(format!(
                        "refusing to remove daemon socket {} without confirming it is stale and owned by current user",
                        socket_path.display()
                    ))
                    .into());
                }
            },
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                println!("Daemon is not running.");
                return Ok(());
            }
            Err(err) => {
                return Err(io::Error::other(format!(
                    "failed to inspect daemon socket {}: {err}",
                    socket_path.display()
                ))
                .into());
            }
        }
    }

    if is_symlink_path_async(&pid_path).await {
        let _ = tokio::fs::remove_file(&pid_path).await;
        let _ = cleanup_stale_socket_async(socket_path).await;
        println!("Removed symlink daemon PID file.");
        return Ok(());
    }

    let pid_path_for_read = pid_path.clone();
    let pid_opt = tokio::task::spawn_blocking(move || read_pid_file(&pid_path_for_read))
        .await
        .map_err(|e| io::Error::other(format!("read_pid_file task failed: {e}")))?;
    let Some(pid) = pid_opt else {
        match probe_socket_async(socket_path).await {
            SocketProbe::AbsentOrStale => {
                let _ = tokio::fs::remove_file(&pid_path).await;
                let _ = cleanup_stale_socket_async(socket_path).await;
                println!("Removed invalid daemon PID file.");
                return Ok(());
            }
            SocketProbe::LiveSameUid => {
                return Err(io::Error::other(format!(
                    "daemon socket {} is reachable, but PID file {} is invalid",
                    socket_path.display(),
                    pid_path.display()
                ))
                .into());
            }
            SocketProbe::LiveOrUntrusted => {
                return Err(io::Error::other(format!(
                    "refusing to remove invalid daemon PID file {}: socket {} is live or untrusted",
                    pid_path.display(),
                    socket_path.display()
                ))
                .into());
            }
        }
    };

    let alive = tokio::task::spawn_blocking(move || is_pid_alive(pid))
        .await
        .map_err(|e| io::Error::other(format!("is_pid_alive task failed: {e}")))?;
    if !alive {
        match probe_socket_async(socket_path).await {
            SocketProbe::AbsentOrStale => {
                let _ = tokio::fs::remove_file(&pid_path).await;
                let _ = cleanup_stale_socket_async(socket_path).await;
                println!("Cleaned up stale daemon PID file (pid {pid} not running).");
                return Ok(());
            }
            SocketProbe::LiveSameUid => {
                return Err(io::Error::other(format!(
                    "daemon pid {pid} is not running, but daemon socket {} is reachable",
                    socket_path.display()
                ))
                .into());
            }
            SocketProbe::LiveOrUntrusted => {
                return Err(io::Error::other(format!(
                    "refusing to clean up daemon PID file (pid {pid} not running): socket {} is live or untrusted",
                    socket_path.display()
                ))
                .into());
            }
        }
    }

    let is_grein = tokio::task::spawn_blocking(move || is_grein_process(pid))
        .await
        .map_err(|e| io::Error::other(format!("is_grein_process task failed: {e}")))?;
    if !is_grein {
        match probe_socket_async(socket_path).await {
            SocketProbe::AbsentOrStale => {
                let _ = tokio::fs::remove_file(&pid_path).await;
                let _ = cleanup_stale_socket_async(socket_path).await;
                println!(
                    "Refused to signal non-grein pid {pid}; cleaned up stale daemon PID file."
                );
                return Ok(());
            }
            SocketProbe::LiveSameUid => {
                return Err(io::Error::other(format!(
                    "refusing to signal pid {pid} (not a grein process), and daemon socket {} is reachable",
                    socket_path.display()
                ))
                .into());
            }
            SocketProbe::LiveOrUntrusted => {
                return Err(io::Error::other(format!(
                    "refusing to signal pid {pid} (not a grein process), and daemon socket {} is live or untrusted",
                    socket_path.display()
                ))
                .into());
            }
        }
    }

    send_sigterm(pid)?;
    let deadline = Instant::now() + STOP_TIMEOUT;
    loop {
        let alive = tokio::task::spawn_blocking(move || is_pid_alive(pid))
            .await
            .map_err(|e| io::Error::other(format!("is_pid_alive task failed: {e}")))?;
        if !alive {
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

    if path_exists_or_symlink_async(&pid_path).await
        && remove_pid_if_matches(socket_path, &pid_path, pid).await
    {
        let _ = cleanup_stale_socket_async(socket_path).await;
    }
    println!("Stopped grein daemon (pid {pid}).");
    Ok(())
}

#[cfg(test)]
#[path = "daemon_ctl_tests.rs"]
mod tests_bugscan;

#[cfg(test)]
mod tests {
    use super::*;

    struct ChildGuard(std::process::Child);

    impl Drop for ChildGuard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[test]
    fn collect_daemon_status_uses_global_socket_and_pid_paths() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _xdg = crate::test_env::isolate_xdg_blocking(temp.path());

        let socket_path = crate::daemon::default_socket_path();
        let status = collect_daemon_status(&socket_path);
        assert_eq!(
            socket_path.file_name().and_then(|n| n.to_str()),
            Some("daemon.sock")
        );
        assert_eq!(status.pid_path, socket_path.with_extension("pid"));
        assert!(!status.running);
        assert!(!status.stale);
    }

    #[test]
    fn zombie_stat_helpers_detect_linux_and_bsd_macos_zombies() {
        assert!(is_ps_stat_zombie("Z"));
        assert!(is_ps_stat_zombie(" Z+ "));
        assert!(is_ps_stat_zombie("ZN"));
        assert!(!is_ps_stat_zombie("S+"));
        assert!(!is_ps_stat_zombie("R"));
        assert!(!is_ps_stat_zombie(""));

        assert!(is_linux_proc_stat_zombie(
            "42 (grein daemon) Z 1 42 42 0 -1 0"
        ));
        assert!(is_linux_proc_stat_zombie("42 (grein) X 1 42 42 0 -1 0"));
        assert!(!is_linux_proc_stat_zombie("42 (grein) S 1 42 42 0 -1 0"));
        assert!(!is_linux_proc_stat_zombie("malformed"));
    }

    #[tokio::test]
    async fn broken_symlinks_are_detected_as_stale_and_cleaned_up_without_following() {
        let temp = tempfile::tempdir().expect("tempdir");
        let sock = temp.path().join("broken.sock");
        let pid_path = pid_path_for_socket(&sock);

        std::os::unix::fs::symlink(temp.path().join("nonexistent-sock"), &sock)
            .expect("broken sock symlink");
        let status = collect_daemon_status(&sock);
        assert!(status.socket_exists);
        assert!(!status.socket_reachable);
        assert!(!status.running);
        assert!(status.stale);

        // Broken PID symlink + live target file: stop_daemon must unlink symlinks without touching target.
        let secret = temp.path().join("secret.txt");
        std::fs::write(&secret, "keep-me\n").expect("write secret");
        std::os::unix::fs::symlink(temp.path().join("nonexistent-pid"), &pid_path)
            .expect("broken pid symlink");
        stop_daemon(&sock).await.expect("cleanup broken symlinks");
        assert!(std::fs::symlink_metadata(&sock).is_err());
        assert!(std::fs::symlink_metadata(&pid_path).is_err());

        // Symlink pointing to an existing file must also be removed without modifying the target.
        std::os::unix::fs::symlink(&secret, &pid_path).expect("pid symlink to secret");
        std::os::unix::fs::symlink(&secret, &sock).expect("sock symlink to secret");
        stop_daemon(&sock).await.expect("cleanup symlinks");
        assert!(std::fs::symlink_metadata(&sock).is_err());
        assert!(std::fs::symlink_metadata(&pid_path).is_err());
        assert_eq!(std::fs::read_to_string(&secret).unwrap(), "keep-me\n");
    }

    #[tokio::test]
    async fn stop_daemon_refuses_to_signal_non_grein_pid_and_cleans_stale_pid() {
        let temp = tempfile::tempdir().expect("tempdir");
        let sock = temp.path().join("recycled.sock");
        let pid_path = pid_path_for_socket(&sock);

        let child = ChildGuard(
            std::process::Command::new("sleep")
                .arg("30")
                .spawn()
                .expect("spawn sleep"),
        );
        let sleep_pid = child.0.id();
        std::fs::write(&pid_path, format!("{sleep_pid}\n")).expect("write pid");

        let res = stop_daemon(&sock).await;
        assert!(res.is_ok(), "unexpected error: {res:?}");
        assert!(
            is_pid_alive(sleep_pid),
            "stop_daemon must NOT send SIGTERM to recycled non-grein PID {sleep_pid}"
        );
        assert!(
            std::fs::symlink_metadata(&pid_path).is_err(),
            "stale pid file must be cleaned up"
        );
    }

    #[test]
    fn read_pid_file_rejects_symlink_with_o_nofollow() {
        let temp = tempfile::tempdir().expect("tempdir");
        let target = temp.path().join("real.pid");
        std::fs::write(&target, "12345\n").expect("write target");
        let link = temp.path().join("link.pid");
        std::os::unix::fs::symlink(&target, &link).expect("symlink");

        assert_eq!(
            read_pid_file(&link),
            None,
            "read_pid_file must refuse symlink via O_NOFOLLOW"
        );
    }

    #[test]
    fn collect_daemon_status_ignores_recycled_non_grein_pid_and_checks_socket_symlinks() {
        let temp = tempfile::tempdir().expect("tempdir");
        let sock = temp.path().join("recycled_status.sock");
        let pid_path = pid_path_for_socket(&sock);

        let child = ChildGuard(
            std::process::Command::new("sleep")
                .arg("30")
                .spawn()
                .expect("spawn sleep"),
        );
        let sleep_pid = child.0.id();
        std::fs::write(&pid_path, format!("{sleep_pid}\n")).expect("write pid");

        let status = collect_daemon_status(&sock);
        assert!(
            !status.pid_alive,
            "non-grein PID must not be reported alive"
        );
        assert!(
            !status.running,
            "daemon must not be reported running for non-grein PID"
        );
        assert!(status.stale);

        drop(child);

        let real_sock = temp.path().join("real.sock");
        let _listener = std::os::unix::net::UnixListener::bind(&real_sock).expect("bind real");
        assert!(is_live_non_symlink_socket(&real_sock));

        let sym_sock = temp.path().join("sym.sock");
        std::os::unix::fs::symlink(&real_sock, &sym_sock).expect("symlink sock");
        assert!(!is_live_non_symlink_socket(&sym_sock));

        let regular_file = temp.path().join("regular.txt");
        std::fs::write(&regular_file, "hi").expect("write regular");
        assert!(!is_live_non_symlink_socket(&regular_file));
    }

    #[tokio::test]
    async fn stop_daemon_preserves_invalid_pid_when_socket_path_is_regular_file() {
        let temp = tempfile::tempdir().expect("tempdir");
        let sock = temp.path().join("untrusted.sock");
        let pid_path = pid_path_for_socket(&sock);
        std::fs::write(&sock, "not-a-socket").expect("write regular file at socket path");
        std::fs::write(&pid_path, "not-a-pid\n").expect("write invalid pid");

        let err = stop_daemon(&sock)
            .await
            .expect_err("must refuse removing PID file when socket path is untrusted");
        assert!(
            err.to_string().contains("live or untrusted"),
            "unexpected error: {err}"
        );
        assert!(pid_path.exists(), "PID file must be preserved");
        assert!(
            sock.exists(),
            "regular file at socket path must be preserved"
        );
    }
}
