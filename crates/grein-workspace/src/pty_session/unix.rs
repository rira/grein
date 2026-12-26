#[cfg(target_os = "linux")]
use std::ffi::c_char;
use std::ffi::CStr;
use std::fs::OpenOptions;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub(crate) const POLL_TIMEOUT_MS: i32 = 100;

pub(crate) const SCRUBBED_TERMINAL_ENV_VARS: &[&str] = &[
    "TERM_PROGRAM",
    "TERM_PROGRAM_VERSION",
    "KITTY_WINDOW_ID",
    "KITTY_INSTALLATION_DIR",
    "KITTY_PID",
    "GHOSTTY_RESOURCES_DIR",
    "GHOSTTY_BIN_DIR",
    "WEZTERM_PANE",
    "WEZTERM_EXECUTABLE",
    "TMUX",
    "TMUX_PANE",
    "ZELLIJ",
    "ZELLIJ_SESSION_NAME",
    "WT_SESSION",
    "COLUMNS",
    "LINES",
];

const RESET_CHILD_SIGNALS: &[libc::c_int] = &[
    libc::SIGINT,
    libc::SIGQUIT,
    libc::SIGTSTP,
    libc::SIGTTIN,
    libc::SIGTTOU,
    libc::SIGCHLD,
    libc::SIGPIPE,
];

#[cfg(all(unix, not(target_os = "linux")))]
static PTSNAME_LOCK: Mutex<()> = Mutex::new(());
static PTY_SPAWN_LOCK: Mutex<()> = Mutex::new(());

pub(crate) fn lock_pty_spawn() -> std::sync::MutexGuard<'static, ()> {
    PTY_SPAWN_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub(super) struct ChildProcess {
    pub(super) pid: libc::pid_t,
    pub(super) reaped: bool,
    pub(super) exit_code: Option<i32>,
}

impl ChildProcess {
    pub(super) fn try_wait(&mut self) -> Option<i32> {
        if self.reaped || self.pid <= 1 {
            return self.exit_code;
        }
        let mut status: libc::c_int = 0;
        loop {
            // SAFETY: `self.pid > 1` identifies a spawned child owned by this struct and
            // `&mut status` points to valid, writable stack memory for `waitpid`.
            let rc = unsafe { libc::waitpid(self.pid, &mut status, libc::WNOHANG) };
            if rc == self.pid {
                let code = decode_wait_status(status);
                self.reaped = true;
                self.exit_code = Some(code);
                return Some(code);
            }
            if rc == 0 {
                return None;
            }
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            if err.raw_os_error() == Some(libc::ECHILD) {
                self.reaped = true;
            }
            return self.exit_code;
        }
    }

    pub(super) fn exited_status_nowait(&mut self) -> Option<Option<i32>> {
        if self.reaped {
            return Some(self.exit_code);
        }
        if self.pid <= 1 {
            return None;
        }
        loop {
            // SAFETY: `libc::siginfo_t` is a C POD struct where all-zeros is a valid initial state
            // before passing `&mut info` to `waitid`.
            let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
            // SAFETY: `self.pid > 1` identifies a spawned child owned by this struct, `&mut info`
            // points to valid writable stack memory, and `WNOWAIT` leaves the child unreaped so
            // the PID cannot be recycled before signaling `-pid` and calling `waitpid`.
            let rc = unsafe {
                libc::waitid(
                    libc::P_PID,
                    self.pid as libc::id_t,
                    &mut info,
                    libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
                )
            };
            if rc == 0 {
                if info.si_signo != libc::SIGCHLD {
                    return None;
                }
                let matched_pid = {
                    #[cfg(any(target_os = "linux", target_os = "android"))]
                    {
                        // SAFETY: `waitid` returned 0 with `si_signo == SIGCHLD`, initializing the
                        // child-exit union fields read by `si_pid()`.
                        unsafe { info.si_pid() == self.pid }
                    }
                    #[cfg(not(any(target_os = "linux", target_os = "android")))]
                    {
                        info.si_pid == self.pid
                    }
                };
                if !matched_pid {
                    return None;
                }
                let decoded = {
                    #[cfg(any(target_os = "linux", target_os = "android"))]
                    {
                        match info.si_code {
                            // SAFETY: `waitid` returned 0 with `si_signo == SIGCHLD` and
                            // `si_code == CLD_EXITED`, initializing `si_status()`.
                            libc::CLD_EXITED => Some(unsafe { info.si_status() }),
                            libc::CLD_KILLED | libc::CLD_DUMPED => {
                                // SAFETY: `waitid` returned 0 with `si_signo == SIGCHLD` and
                                // `si_code` is `CLD_KILLED` or `CLD_DUMPED`, initializing `si_status()`.
                                Some(128 + unsafe { info.si_status() })
                            }
                            _ => None,
                        }
                    }
                    #[cfg(not(any(target_os = "linux", target_os = "android")))]
                    {
                        match info.si_code {
                            libc::CLD_EXITED => Some(info.si_status),
                            libc::CLD_KILLED | libc::CLD_DUMPED => Some(128 + info.si_status),
                            _ => None,
                        }
                    }
                };
                return Some(decoded);
            }
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            if err.raw_os_error() == Some(libc::ECHILD) {
                self.reaped = true;
                return Some(self.exit_code);
            }
            return None;
        }
    }
}

pub(crate) fn resolve_shell(shell_override: Option<&str>) -> String {
    if let Some(shell) = shell_override.filter(|s| !s.trim().is_empty()) {
        return shell.to_string();
    }
    if let Ok(shell) = std::env::var("SHELL") {
        if !shell.trim().is_empty() {
            return shell;
        }
    }
    "/bin/sh".to_string()
}

pub(super) fn build_pty_command(shell: &str, cwd: &Path, extra_env: &[(&str, &str)]) -> Command {
    let mut cmd = Command::new(shell);
    cmd.current_dir(cwd)
        .env("TERM", "xterm-256color")
        .env("COLORTERM", "truecolor")
        .env("GREIN", "1");
    for &var in SCRUBBED_TERMINAL_ENV_VARS {
        cmd.env_remove(var);
    }
    for &(key, value) in extra_env {
        cmd.env(key, value);
    }
    cmd
}

// SAFETY: Must only be called in a post-fork child (`pre_exec`) context where async-signal-safe
// libc calls (`sigemptyset`, `sigprocmask`, `signal`) are valid and no locks or heap allocations
// occur.
pub(crate) unsafe fn reset_child_signals() -> io::Result<()> {
    let mut set = std::mem::MaybeUninit::<libc::sigset_t>::uninit();
    if libc::sigemptyset(set.as_mut_ptr()) < 0 {
        return Err(io::Error::last_os_error());
    }
    let set = set.assume_init();
    if libc::sigprocmask(libc::SIG_SETMASK, &set, std::ptr::null_mut()) < 0 {
        return Err(io::Error::last_os_error());
    }
    for &sig in RESET_CHILD_SIGNALS {
        if libc::signal(sig, libc::SIG_DFL) == libc::SIG_ERR {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

fn set_cloexec(fd: RawFd) -> io::Result<()> {
    // SAFETY: `fd` is an open file descriptor owned by the caller; `F_SETFD` with `FD_CLOEXEC`
    // takes an integer flag and accesses no Rust memory.
    let rc = unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
    if rc < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub(crate) fn set_nonblocking(fd: RawFd) -> io::Result<()> {
    // SAFETY: `fd` is an open file descriptor owned by the caller; `F_GETFL` takes no pointer.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `fd` is an open file descriptor owned by the caller; `F_SETFL` sets integer status
    // flags preserving existing flags returned by `F_GETFL`.
    if unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn open_master_fd() -> io::Result<OwnedFd> {
    #[cfg(target_os = "linux")]
    let raw_fd = {
        // SAFETY: `posix_openpt` takes only integer open flags and accesses no Rust memory.
        let fd = unsafe { libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC) };
        if fd < 0 && io::Error::last_os_error().kind() == io::ErrorKind::InvalidInput {
            // SAFETY: Fallback retry without `O_CLOEXEC` takes only integer flags; `set_cloexec`
            // is applied immediately after wrapping the returned FD.
            unsafe { libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY) }
        } else {
            fd
        }
    };
    #[cfg(not(target_os = "linux"))]
    // SAFETY: `posix_openpt` takes only integer open flags; `set_cloexec` is applied immediately
    // after wrapping the returned FD.
    let raw_fd = unsafe { libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY) };

    if raw_fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `posix_openpt` returned a newly allocated, valid, uniquely owned FD (`raw_fd >= 0`).
    let owned = unsafe { OwnedFd::from_raw_fd(raw_fd) };
    set_cloexec(owned.as_raw_fd())?;
    Ok(owned)
}

fn slave_pty_path(master_fd: &OwnedFd) -> io::Result<PathBuf> {
    #[cfg(target_os = "linux")]
    {
        let mut buf = [0 as c_char; 256];
        // SAFETY: `master_fd` is a live owned PTY master FD and `buf` is a writable stack buffer
        // of length `buf.len()` for `ptsname_r` to populate with a NUL-terminated path.
        let rc = unsafe { libc::ptsname_r(master_fd.as_raw_fd(), buf.as_mut_ptr(), buf.len()) };
        if rc != 0 {
            return Err(if rc > 0 {
                io::Error::from_raw_os_error(rc)
            } else {
                io::Error::last_os_error()
            });
        }
        // SAFETY: `ptsname_r` returned 0, guaranteeing `buf` contains a valid NUL-terminated C
        // string that remains live for the duration of the borrow.
        let path = unsafe { CStr::from_ptr(buf.as_ptr()) }
            .to_str()
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        Ok(PathBuf::from(path))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _guard = PTSNAME_LOCK
            .lock()
            .map_err(|_| io::Error::other("ptsname lock poisoned"))?;
        // SAFETY: `PTSNAME_LOCK` serializes access to `ptsname`'s static buffer and `master_fd`
        // is a live owned PTY master FD.
        let ptr = unsafe { libc::ptsname(master_fd.as_raw_fd()) };
        if ptr.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `ptr` is non-null, NUL-terminated, and protected by `_guard` until copied into
        // `PathBuf`.
        let path = unsafe { CStr::from_ptr(ptr) }
            .to_str()
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        Ok(PathBuf::from(path))
    }
}

pub(super) fn set_pty_winsize(fd: RawFd, rows: u16, cols: u16) -> io::Result<()> {
    let ws = libc::winsize {
        ws_row: rows,
        ws_col: cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    loop {
        // SAFETY: `fd` is a valid open PTY descriptor provided by the caller and `&ws` points to a
        // live, initialized `libc::winsize` for `TIOCSWINSZ`.
        #[allow(clippy::unnecessary_cast)]
        let rc = unsafe { libc::ioctl(fd, libc::TIOCSWINSZ as _, &ws) };
        if rc >= 0 {
            return Ok(());
        }
        let err = io::Error::last_os_error();
        if err.kind() != io::ErrorKind::Interrupted {
            return Err(err);
        }
    }
}

fn disable_pty_ixon(fd: RawFd) {
    let mut termios = std::mem::MaybeUninit::<libc::termios>::uninit();
    loop {
        // SAFETY: `fd` is a live open PTY slave FD and `termios.as_mut_ptr()` points to writable,
        // properly aligned storage for `tcgetattr`.
        if unsafe { libc::tcgetattr(fd, termios.as_mut_ptr()) } == 0 {
            break;
        }
        let err = io::Error::last_os_error();
        if err.kind() != io::ErrorKind::Interrupted {
            tracing::warn!(
                error = %err,
                "failed to read PTY termios attributes to clear IXON"
            );
            return;
        }
    }
    // SAFETY: `tcgetattr` returned 0 above, so `termios` is fully initialized.
    let mut termios = unsafe { termios.assume_init() };
    termios.c_iflag &= !libc::IXON;
    loop {
        // SAFETY: `fd` is a live open PTY slave FD and `&termios` points to a fully initialized
        // `libc::termios` value.
        if unsafe { libc::tcsetattr(fd, libc::TCSANOW, &termios) } == 0 {
            return;
        }
        let err = io::Error::last_os_error();
        if err.kind() != io::ErrorKind::Interrupted {
            tracing::warn!(
                error = %err,
                "failed to clear IXON on PTY termios"
            );
            return;
        }
    }
}

pub(crate) fn open_pty_pair(rows: u16, cols: u16) -> io::Result<(OwnedFd, OwnedFd)> {
    let master_fd = open_master_fd()?;
    // SAFETY: `master_fd` is a live owned PTY master FD returned by `posix_openpt`.
    if unsafe { libc::grantpt(master_fd.as_raw_fd()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `master_fd` is a live owned PTY master FD returned by `posix_openpt`.
    if unsafe { libc::unlockpt(master_fd.as_raw_fd()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let slave_path = slave_pty_path(&master_fd)?;

    let slave_flags = libc::O_NOCTTY | libc::O_CLOEXEC;

    let slave_file = OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(slave_flags)
        .open(&slave_path)?;
    let slave_fd = OwnedFd::from(slave_file);
    set_cloexec(slave_fd.as_raw_fd())?;
    set_pty_winsize(slave_fd.as_raw_fd(), rows, cols)?;
    disable_pty_ixon(slave_fd.as_raw_fd());

    Ok((master_fd, slave_fd))
}

pub(crate) fn create_wake_pipe() -> io::Result<(OwnedFd, OwnedFd)> {
    let mut fds = [0 as libc::c_int; 2];
    #[cfg(target_os = "linux")]
    {
        // SAFETY: `fds` is a valid writable 2-element `c_int` array for `pipe2`.
        if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) } < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `pipe2` returned 0, so `fds[0]` and `fds[1]` are distinct, newly created, valid
        // uniquely owned file descriptors.
        let read_fd = unsafe { OwnedFd::from_raw_fd(fds[0]) };
        // SAFETY: `fds[1]` is the distinct write end returned by `pipe2`.
        let write_fd = unsafe { OwnedFd::from_raw_fd(fds[1]) };
        Ok((read_fd, write_fd))
    }
    #[cfg(not(target_os = "linux"))]
    {
        // SAFETY: `fds` is a valid writable 2-element `c_int` array for `pipe`.
        if unsafe { libc::pipe(fds.as_mut_ptr()) } < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `pipe` returned 0, so `fds[0]` is a valid uniquely owned read-end FD.
        let read_fd = unsafe { OwnedFd::from_raw_fd(fds[0]) };
        // SAFETY: `pipe` returned 0, so `fds[1]` is a distinct valid uniquely owned write-end FD.
        let write_fd = unsafe { OwnedFd::from_raw_fd(fds[1]) };
        set_cloexec(read_fd.as_raw_fd())?;
        set_cloexec(write_fd.as_raw_fd())?;
        set_nonblocking(read_fd.as_raw_fd())?;
        set_nonblocking(write_fd.as_raw_fd())?;
        Ok((read_fd, write_fd))
    }
}

pub(super) fn send_signal_to_process_group(pid: libc::pid_t, sig: libc::c_int) {
    if pid <= 1 {
        return;
    }
    // SAFETY: `pid > 1` ensures `-pid` targets only the child's isolated process group (never
    // process group 0 or all processes via -1), and callers only invoke this while the session
    // leader has not been reaped.
    let pgid_rc = unsafe { libc::kill(-pid, sig) };
    if pgid_rc < 0 || sig == libc::SIGKILL {
        // SAFETY: `pid > 1` targets only the single unreaped child process ID.
        let _ = unsafe { libc::kill(pid, sig) };
    }
}

fn decode_wait_status(status: libc::c_int) -> i32 {
    if libc::WIFEXITED(status) {
        libc::WEXITSTATUS(status)
    } else if libc::WIFSIGNALED(status) {
        128 + libc::WTERMSIG(status)
    } else {
        -1
    }
}

pub(crate) fn exit_status_code(status: ExitStatus) -> i32 {
    if let Some(code) = status.code() {
        code
    } else if let Some(sig) = status.signal() {
        128 + sig
    } else {
        -1
    }
}

pub(super) fn write_all_to_fd(
    fd: RawFd,
    write_lock: &Mutex<()>,
    shutdown: &AtomicBool,
    exited: &AtomicBool,
    bytes: &[u8],
    timeout: Duration,
) -> io::Result<()> {
    if bytes.is_empty() {
        return Ok(());
    }
    if shutdown.load(Ordering::Acquire) {
        return Err(io::Error::new(
            io::ErrorKind::BrokenPipe,
            "pty session is shutting down",
        ));
    }
    if exited.load(Ordering::Acquire) {
        return Err(io::Error::new(
            io::ErrorKind::BrokenPipe,
            "pty child has exited",
        ));
    }
    let _guard = write_lock
        .lock()
        .map_err(|_| io::Error::other("pty write mutex poisoned"))?;
    let deadline = Instant::now() + timeout;
    let mut offset = 0usize;
    while offset < bytes.len() {
        if shutdown.load(Ordering::Acquire) {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "pty session is shutting down",
            ));
        }
        if exited.load(Ordering::Acquire) {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "pty child has exited",
            ));
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "timed out writing to pty master",
            ));
        }
        let slice = &bytes[offset..];
        // SAFETY: `fd` is a valid open PTY master FD kept alive by the caller and `slice` is a
        // live readable byte slice of length `slice.len()`.
        let written = unsafe { libc::write(fd, slice.as_ptr().cast(), slice.len()) };
        if written > 0 {
            offset += written as usize;
            continue;
        }
        if written == 0 {
            return Err(io::Error::new(
                io::ErrorKind::WriteZero,
                "wrote zero bytes to pty master",
            ));
        }
        let err = io::Error::last_os_error();
        if err.kind() == io::ErrorKind::Interrupted {
            continue;
        }
        if err.kind() == io::ErrorKind::WouldBlock {
            let poll_ms = i32::try_from(remaining.as_millis())
                .unwrap_or(POLL_TIMEOUT_MS)
                .clamp(1, POLL_TIMEOUT_MS);
            let mut pfd = libc::pollfd {
                fd,
                events: libc::POLLOUT,
                revents: 0,
            };
            // SAFETY: `&mut pfd` points to a single initialized `libc::pollfd` matching `nfds = 1`
            // and `fd` is a valid open PTY master FD.
            let prc = unsafe { libc::poll(&mut pfd, 1, poll_ms) };
            if prc < 0 {
                let perr = io::Error::last_os_error();
                if perr.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(perr);
            }
            if prc > 0 && (pfd.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL)) != 0 {
                return Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "pty master closed during write",
                ));
            }
            continue;
        }
        return Err(err);
    }
    Ok(())
}

pub(super) fn try_write_to_fd(
    fd: RawFd,
    write_lock: &Mutex<()>,
    shutdown: &AtomicBool,
    exited: &AtomicBool,
    bytes: &[u8],
) -> io::Result<usize> {
    if bytes.is_empty() {
        return Ok(0);
    }
    if shutdown.load(Ordering::Acquire) {
        return Err(io::Error::new(
            io::ErrorKind::BrokenPipe,
            "pty session is shutting down",
        ));
    }
    if exited.load(Ordering::Acquire) {
        return Err(io::Error::new(
            io::ErrorKind::BrokenPipe,
            "pty child has exited",
        ));
    }
    let _guard = match write_lock.try_lock() {
        Ok(guard) => guard,
        Err(std::sync::TryLockError::WouldBlock) => {
            return Err(io::Error::from(io::ErrorKind::WouldBlock));
        }
        Err(std::sync::TryLockError::Poisoned(_)) => {
            return Err(io::Error::other("pty write mutex poisoned"));
        }
    };
    if shutdown.load(Ordering::Acquire) {
        return Err(io::Error::new(
            io::ErrorKind::BrokenPipe,
            "pty session is shutting down",
        ));
    }
    if exited.load(Ordering::Acquire) {
        return Err(io::Error::new(
            io::ErrorKind::BrokenPipe,
            "pty child has exited",
        ));
    }
    let mut offset = 0usize;
    while offset < bytes.len() {
        let slice = &bytes[offset..];
        // SAFETY: `fd` is a valid open PTY master FD kept alive by the caller and `slice` is a
        // live readable byte slice of length `slice.len()`.
        let written = unsafe { libc::write(fd, slice.as_ptr().cast(), slice.len()) };
        if written > 0 {
            offset += written as usize;
            continue;
        }
        if written == 0 {
            if offset > 0 {
                return Ok(offset);
            }
            return Err(io::Error::new(
                io::ErrorKind::WriteZero,
                "wrote zero bytes to pty master",
            ));
        }
        let err = io::Error::last_os_error();
        if err.kind() == io::ErrorKind::Interrupted {
            continue;
        }
        if err.kind() == io::ErrorKind::WouldBlock {
            if offset > 0 {
                return Ok(offset);
            }
            return Err(io::Error::from(io::ErrorKind::WouldBlock));
        }
        return Err(err);
    }
    Ok(offset)
}
