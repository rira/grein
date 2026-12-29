pub(crate) mod csi_compat;
#[cfg(any(unix, test))]
pub(crate) mod reader;
pub(crate) mod scanner;
pub(crate) mod state;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_ws5;
#[cfg(unix)]
pub(crate) mod unix;
pub(crate) mod vt_tracker;

use std::io;
#[cfg(unix)]
use std::os::fd::{AsRawFd, OwnedFd};
#[cfg(unix)]
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
#[cfg(target_os = "macos")]
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
#[cfg(unix)]
use std::thread;
use std::thread::JoinHandle;
#[cfg(unix)]
use std::time::{Duration, Instant};

#[cfg(unix)]
use self::reader::{spawn_reader_thread, PtyReaderContext};
use self::state::PtyState;

// Work around upstream vt100-0.15.2 Grid::col_wrap unsigned underflow/panic on 1-row or 1-col screens.
pub(crate) const MIN_PTY_ROWS: u16 = 2;
pub(crate) const MIN_PTY_COLS: u16 = 2;
#[cfg(unix)]
use self::unix::{
    build_pty_command, create_wake_pipe, lock_pty_spawn, open_pty_pair, reset_child_signals,
    resolve_shell, send_signal_to_process_group, set_nonblocking, set_pty_winsize, try_write_to_fd,
    write_all_to_fd, ChildProcess,
};

pub use state::{PtyCell, PtyColor, PtyMouseEncoding, PtyMouseMode, PtyScreenSnapshot};

#[cfg(unix)]
const DROP_SIGHUP_GRACE: Duration = Duration::from_millis(100);
#[cfg(unix)]
const DROP_SIGKILL_GRACE: Duration = Duration::from_millis(500);
#[cfg(unix)]
const DROP_POLL_INTERVAL: Duration = Duration::from_millis(5);
#[cfg(unix)]
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);

#[cfg(unix)]
pub(super) fn should_signal_pgid(
    pgid: libc::pid_t,
    reaped: bool,
    live_fg: Option<libc::pid_t>,
) -> bool {
    if pgid <= 1 {
        return false;
    }
    !reaped || live_fg == Some(pgid)
}

#[cfg(unix)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct DropSignalTarget {
    pub(super) pgid: libc::pid_t,
    pub(super) include_leader: bool,
}

#[cfg(unix)]
pub(super) fn collect_drop_signal_targets(
    pid: libc::pid_t,
    reaped: bool,
    live_fg: Option<libc::pid_t>,
) -> Vec<DropSignalTarget> {
    let mut targets = Vec::with_capacity(2);
    if should_signal_pgid(pid, reaped, live_fg) {
        targets.push(DropSignalTarget {
            pgid: pid,
            include_leader: !reaped,
        });
    }
    if let Some(fg) = live_fg {
        if fg > 1 && fg != pid {
            targets.push(DropSignalTarget {
                pgid: fg,
                include_leader: false,
            });
        }
    }
    targets
}

#[cfg(unix)]
fn live_fg_pgid(fd: libc::c_int) -> Option<libc::pid_t> {
    loop {
        // SAFETY: `fd` is a live open PTY master file descriptor owned by `self.master`.
        let pgid = unsafe { libc::tcgetpgrp(fd) };
        if pgid >= 0 {
            return (pgid > 1).then_some(pgid);
        }
        if io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
            return None;
        }
    }
}

#[cfg(target_os = "linux")]
pub(super) fn parse_proc_stat_state_and_pgrp(stat: &str) -> Option<(char, libc::pid_t)> {
    let after_comm = stat.rsplit_once(')')?.1;
    let mut fields = after_comm.split_ascii_whitespace();
    let state = fields.next()?.chars().next()?;
    let _ppid = fields.next()?;
    let pgrp = fields.next()?.parse::<libc::pid_t>().ok()?;
    Some((state, pgrp))
}

#[cfg(unix)]
pub(super) fn process_group_has_other_live_member(pgid: libc::pid_t) -> bool {
    if pgid <= 1 {
        return false;
    }
    #[cfg(target_os = "linux")]
    {
        let Ok(entries) = std::fs::read_dir("/proc") else {
            return process_group_alive(pgid);
        };
        for entry in entries.flatten() {
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            let Ok(member_pid) = name.parse::<libc::pid_t>() else {
                continue;
            };
            if member_pid <= 0 || member_pid == pgid {
                continue;
            }
            let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else {
                continue;
            };
            if let Some((state, member_pgrp)) = parse_proc_stat_state_and_pgrp(&stat) {
                if member_pgrp == pgid && !matches!(state, 'Z' | 'X' | 'x') {
                    return true;
                }
            }
        }
        false
    }
    #[cfg(not(target_os = "linux"))]
    {
        process_group_alive(pgid)
    }
}

#[cfg(unix)]
fn process_group_alive(pgid: libc::pid_t) -> bool {
    if pgid <= 1 {
        return false;
    }
    // SAFETY: `pgid > 1` ensures `-pgid` probes only that process group (never 0 or -1), and
    // callers invoke this only for an unreaped child (holding `child` lock or before `waitpid`)
    // or a live foreground group reported by `tcgetpgrp`.
    let rc = unsafe { libc::kill(-pgid, 0) };
    rc == 0 || io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

#[cfg(unix)]
pub(super) fn signal_process_group_only(pgid: libc::pid_t, sig: libc::c_int) {
    if pgid <= 1 {
        return;
    }
    // SAFETY: `pgid > 1` ensures `-pgid` targets only that process group (never 0 or -1), and
    // callers invoke this only for an unreaped child under the `child` lock (before `waitpid`
    // allows PID reuse) or a live foreground group reported by `tcgetpgrp`.
    let _ = unsafe { libc::kill(-pgid, sig) };
}

/// Reads the current working directory of an OS process ID when supported.
pub fn live_process_cwd(pid: u32) -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    {
        std::fs::read_link(format!("/proc/{pid}/cwd")).ok()
    }
    #[cfg(target_os = "macos")]
    {
        let pid_str = pid.to_string();
        let mut cmd = Command::new("lsof");
        cmd.args(["-a", "-d", "cwd", "-p", &pid_str, "-Fn"]);
        let options = crate::process_runner::ProcessRunOptions {
            timeout: Some(Duration::from_millis(500)),
            isolate_process_group: true,
            ..crate::process_runner::ProcessRunOptions::default()
        };
        let output = crate::process_runner::run_command(cmd, &options).ok()?;
        if !output.status.success() {
            return None;
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        stdout
            .lines()
            .find_map(|line| line.strip_prefix('n'))
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = pid;
        None
    }
}

/// Interactive PTY-backed terminal session with an in-memory VT100 screen parser.
pub struct InteractivePtySession {
    #[cfg(unix)]
    master: Arc<OwnedFd>,
    #[cfg(unix)]
    write_lock: Arc<Mutex<()>>,
    state: Arc<Mutex<PtyState>>,
    #[cfg(unix)]
    child: Arc<Mutex<ChildProcess>>,
    shutdown: Arc<AtomicBool>,
    #[cfg_attr(not(unix), allow(dead_code))]
    exited: Arc<AtomicBool>,
    #[cfg(unix)]
    wake_write: Option<OwnedFd>,
    reader_thread: Option<JoinHandle<()>>,
    on_update: Arc<dyn Fn() + Send + Sync>,
    #[cfg_attr(not(unix), allow(dead_code))]
    shell: Option<String>,
    #[cfg_attr(not(unix), allow(dead_code))]
    extra_env: Vec<(String, String)>,
    pid: u32,
}

impl std::fmt::Debug for InteractivePtySession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InteractivePtySession")
            .field("pid", &self.pid)
            .finish_non_exhaustive()
    }
}

impl InteractivePtySession {
    /// Spawns an interactive shell in a new PTY session rooted at `cwd`.
    pub fn spawn(
        cwd: &Path,
        rows: u16,
        cols: u16,
        shell: Option<&str>,
        on_update: Arc<dyn Fn() + Send + Sync>,
    ) -> io::Result<Self> {
        Self::spawn_with_env(cwd, rows, cols, shell, &[], on_update)
    }

    /// Spawns an interactive shell in a new PTY session rooted at `cwd` with extra environment variables.
    pub fn spawn_with_env(
        cwd: &Path,
        rows: u16,
        cols: u16,
        shell: Option<&str>,
        extra_env: &[(&str, &str)],
        on_update: Arc<dyn Fn() + Send + Sync>,
    ) -> io::Result<Self> {
        #[cfg(unix)]
        {
            Self::spawn_unix(cwd, rows, cols, shell, extra_env, on_update)
        }
        #[cfg(not(unix))]
        {
            let _ = (cwd, rows, cols, shell, extra_env, on_update);
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "InteractivePtySession is only supported on Unix platforms",
            ))
        }
    }

    #[cfg(unix)]
    fn spawn_unix(
        cwd: &Path,
        rows: u16,
        cols: u16,
        shell_override: Option<&str>,
        extra_env: &[(&str, &str)],
        on_update: Arc<dyn Fn() + Send + Sync>,
    ) -> io::Result<Self> {
        let rows = rows.max(MIN_PTY_ROWS);
        let cols = cols.max(MIN_PTY_COLS);
        let shell = resolve_shell(shell_override);

        let (master_fd, wake_read_fd, wake_write_fd, child) = {
            let _spawn_guard = lock_pty_spawn();
            let (master_fd, slave_fd) = open_pty_pair(rows, cols)?;
            set_nonblocking(master_fd.as_raw_fd())?;
            let (wake_read_fd, wake_write_fd) = create_wake_pipe()?;

            let slave_raw_fd = slave_fd.as_raw_fd();
            let mut cmd = build_pty_command(&shell, cwd, extra_env);

            // SAFETY: The `pre_exec` closure runs post-fork in the child and performs only
            // async-signal-safe libc calls (`setsid`, `ioctl`, `signal`, `tcsetpgrp`, `fcntl`,
            // `dup2`, `close`, and `reset_child_signals`) with no heap allocation, locks, or
            // unwinding. `slave_fd` remains open in the parent until after `cmd.spawn()` returns.
            unsafe {
                cmd.pre_exec(move || {
                    if libc::setsid() < 0 {
                        return Err(io::Error::last_os_error());
                    }
                    loop {
                        #[allow(clippy::unnecessary_cast)]
                        if libc::ioctl(slave_raw_fd, libc::TIOCSCTTY as _, 0) >= 0 {
                            break;
                        }
                        let err = io::Error::last_os_error();
                        if err.kind() != io::ErrorKind::Interrupted {
                            return Err(err);
                        }
                    }
                    let _ = libc::signal(libc::SIGTTOU, libc::SIG_IGN);
                    let _ = libc::tcsetpgrp(slave_raw_fd, libc::getpid());
                    for target in [libc::STDIN_FILENO, libc::STDOUT_FILENO, libc::STDERR_FILENO] {
                        if slave_raw_fd == target {
                            if libc::fcntl(target, libc::F_SETFD, 0) < 0 {
                                return Err(io::Error::last_os_error());
                            }
                        } else {
                            loop {
                                if libc::dup2(slave_raw_fd, target) >= 0 {
                                    break;
                                }
                                let err = io::Error::last_os_error();
                                if err.kind() != io::ErrorKind::Interrupted {
                                    return Err(err);
                                }
                            }
                        }
                    }
                    if slave_raw_fd > 2 {
                        let _ = libc::close(slave_raw_fd);
                    }
                    reset_child_signals()
                });
            }

            let spawn_result = cmd.spawn();
            drop(slave_fd);
            let child = spawn_result?;
            (master_fd, wake_read_fd, wake_write_fd, child)
        };

        let pid = child.id();
        let pid_t = libc::pid_t::try_from(pid)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "child PID overflow"))?;
        drop(child);

        let master = Arc::new(master_fd);
        let write_lock = Arc::new(Mutex::new(()));
        let mut pty_state = PtyState::new(rows, cols);
        pty_state.last_os_cwd = std::fs::canonicalize(cwd)
            .ok()
            .map(|p| p.to_string_lossy().into_owned());
        let state = Arc::new(Mutex::new(pty_state));
        let child_proc = Arc::new(Mutex::new(ChildProcess {
            pid: pid_t,
            reaped: false,
            exit_code: None,
        }));
        let shutdown = Arc::new(AtomicBool::new(false));
        let exited = Arc::new(AtomicBool::new(false));

        let reader_thread = match spawn_reader_thread(
            PtyReaderContext {
                master: Arc::clone(&master),
                write_lock: Arc::clone(&write_lock),
                state: Arc::clone(&state),
                child: Arc::clone(&child_proc),
                shutdown: Arc::clone(&shutdown),
                exited: Arc::clone(&exited),
                on_update: Arc::clone(&on_update),
            },
            wake_read_fd,
        ) {
            Ok(handle) => handle,
            Err(err) => {
                send_signal_to_process_group(pid_t, libc::SIGKILL);
                let deadline = Instant::now() + DROP_SIGKILL_GRACE;
                loop {
                    let done = {
                        let mut guard = child_proc.lock().unwrap_or_else(PoisonError::into_inner);
                        guard.reaped || guard.try_wait().is_some()
                    };
                    if done || Instant::now() >= deadline {
                        break;
                    }
                    thread::sleep(DROP_POLL_INTERVAL);
                }
                return Err(err);
            }
        };

        Ok(Self {
            master,
            write_lock,
            state,
            child: child_proc,
            shutdown,
            exited,
            wake_write: Some(wake_write_fd),
            reader_thread: Some(reader_thread),
            on_update,
            shell: shell_override
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            extra_env: extra_env
                .iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect(),
            pid,
        })
    }

    /// Writes raw input bytes (keystrokes, control sequences, or pasted text) to the PTY master.
    pub fn write_bytes(&self, bytes: &[u8]) -> io::Result<()> {
        #[cfg(unix)]
        {
            write_all_to_fd(
                self.master.as_raw_fd(),
                &self.write_lock,
                &self.shutdown,
                &self.exited,
                bytes,
                WRITE_TIMEOUT,
            )?;
            if !bytes.is_empty() {
                let snapped = {
                    let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
                    if guard.scrollback_offset > 0 {
                        guard.scrollback_offset = 0;
                        true
                    } else {
                        false
                    }
                };
                if snapped {
                    (self.on_update)();
                }
            }
            Ok(())
        }
        #[cfg(not(unix))]
        {
            let _ = bytes;
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "InteractivePtySession is only supported on Unix platforms",
            ))
        }
    }

    /// Attempts a non-blocking inline write to the PTY master without polling or blocking on mutexes.
    pub fn try_write_bytes(&self, bytes: &[u8]) -> io::Result<usize> {
        #[cfg(unix)]
        {
            if bytes.is_empty() {
                return Ok(0);
            }
            let written = try_write_to_fd(
                self.master.as_raw_fd(),
                &self.write_lock,
                &self.shutdown,
                &self.exited,
                bytes,
            )?;
            if written > 0 {
                let snapped = match self.state.try_lock() {
                    Ok(mut guard) => {
                        if guard.scrollback_offset > 0 {
                            guard.scrollback_offset = 0;
                            true
                        } else {
                            false
                        }
                    }
                    Err(std::sync::TryLockError::WouldBlock) => false,
                    Err(std::sync::TryLockError::Poisoned(p)) => {
                        let mut guard = p.into_inner();
                        if guard.scrollback_offset > 0 {
                            guard.scrollback_offset = 0;
                            true
                        } else {
                            false
                        }
                    }
                };
                if snapped {
                    (self.on_update)();
                }
            }
            Ok(written)
        }
        #[cfg(not(unix))]
        {
            let _ = bytes;
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "InteractivePtySession is only supported on Unix platforms",
            ))
        }
    }

    /// Resizes both the kernel PTY window dimensions and the VT100 parser screen.
    pub fn resize(&self, rows: u16, cols: u16) -> io::Result<()> {
        let rows = rows.max(MIN_PTY_ROWS);
        let cols = cols.max(MIN_PTY_COLS);
        {
            let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            #[cfg(unix)]
            set_pty_winsize(self.master.as_raw_fd(), rows, cols)?;
            guard.resize(rows, cols);
        }
        (self.on_update)();
        Ok(())
    }

    /// Sets the scrollback viewport offset (clamped to available scrollback rows).
    pub fn set_scrollback(&self, offset: usize) -> usize {
        let resolved = {
            let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            guard.clamp_scrollback_offset(offset)
        };
        (self.on_update)();
        resolved
    }

    /// Adjusts the scrollback viewport offset by `delta` rows (positive scrolls up).
    pub fn scroll_by(&self, delta: isize) -> usize {
        let resolved = {
            let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            let next = if delta >= 0 {
                guard
                    .scrollback_offset
                    .saturating_add(usize::try_from(delta).unwrap_or(0))
            } else {
                guard.scrollback_offset.saturating_sub(delta.unsigned_abs())
            };
            guard.clamp_scrollback_offset(next)
        };
        (self.on_update)();
        resolved
    }

    /// Captures a consistent snapshot of the current VT100 screen and exit state.
    pub fn snapshot(&self) -> PtyScreenSnapshot {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .snapshot()
    }

    /// Returns the OS process ID of the spawned shell child process.
    pub fn child_pid(&self) -> u32 {
        self.pid
    }

    /// Returns whether the spawned child process has exited.
    pub fn is_exited(&self) -> bool {
        self.exited.load(Ordering::Acquire)
    }

    /// Returns the live OS working directory of the child process while running.
    pub fn live_cwd(&self) -> Option<PathBuf> {
        if self.is_exited() {
            return None;
        }
        live_process_cwd(self.pid)
    }

    /// Returns the latest non-empty terminal window title emitted via OSC 0/2.
    pub fn terminal_title(&self) -> Option<String> {
        let guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let title = guard.vt.screen().title().trim();
        (!title.is_empty()).then(|| title.to_string())
    }

    /// Spawns a fresh PTY session in `cwd` preserving current dimensions, shell, env, and update callback.
    pub fn restart_in_cwd(&self, cwd: &Path) -> io::Result<Self> {
        let (rows, cols) = self
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .vt
            .screen()
            .size();
        let env_refs: Vec<(&str, &str)> = self
            .extra_env
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        Self::spawn_with_env(
            cwd,
            rows,
            cols,
            self.shell.as_deref(),
            &env_refs,
            Arc::clone(&self.on_update),
        )
    }

    /// Polls the child process OS working directory as a fallback when OSC 7 is unavailable.
    pub fn poll_os_cwd(&self) -> Option<String> {
        if self.is_exited() {
            return None;
        }
        {
            let guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            if guard.exited {
                return None;
            }
        }

        let raw_cwd = live_process_cwd(self.pid)?;
        let canon = std::fs::canonicalize(raw_cwd).ok()?;
        if !canon.is_dir() {
            return None;
        }
        let canon_str = canon.to_string_lossy().into_owned();

        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if guard.exited || guard.last_os_cwd.as_deref() == Some(canon_str.as_str()) {
            return None;
        }
        guard.last_os_cwd = Some(canon_str.clone());
        guard.current_cwd = Some(canon_str.clone());
        Some(canon_str)
    }
}

impl Drop for InteractivePtySession {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Release);

        #[cfg(unix)]
        {
            if let Some(wake_write) = self.wake_write.take() {
                let byte = [1u8; 1];
                // SAFETY: `wake_write` is a live owned pipe write-end FD and `byte` is a valid
                // 1-byte readable buffer.
                let _ = unsafe {
                    libc::write(wake_write.as_raw_fd(), byte.as_ptr().cast(), byte.len())
                };
                drop(wake_write);
            }

            let dispatch_signals = |targets: Vec<DropSignalTarget>, sig: libc::c_int| {
                for target in targets {
                    if target.include_leader {
                        send_signal_to_process_group(target.pgid, sig);
                    } else {
                        signal_process_group_only(target.pgid, sig);
                    }
                }
            };

            let master_fd = self.master.as_raw_fd();
            let (pid, mut already_reaped) = {
                let child = self.child.lock().unwrap_or_else(PoisonError::into_inner);
                let live_fg = live_fg_pgid(master_fd);
                let targets = collect_drop_signal_targets(child.pid, child.reaped, live_fg);
                dispatch_signals(targets, libc::SIGHUP);
                (child.pid, child.reaped)
            };

            let wait_for_teardown = |reaped: &mut bool, timeout: Duration, allow_reap: bool| {
                let deadline = Instant::now() + timeout;
                loop {
                    let live_fg = live_fg_pgid(master_fd);
                    let (child_exited, pid_group_alive) = {
                        let mut guard = self.child.lock().unwrap_or_else(PoisonError::into_inner);
                        let exited = if *reaped {
                            true
                        } else if allow_reap {
                            *reaped = guard.reaped || guard.try_wait().is_some();
                            *reaped
                        } else if guard.reaped {
                            *reaped = true;
                            true
                        } else {
                            let exited = guard.exited_status_nowait().is_some();
                            if guard.reaped {
                                *reaped = true;
                            }
                            exited
                        };
                        let pg_alive = should_signal_pgid(pid, *reaped, live_fg)
                            && if exited {
                                process_group_has_other_live_member(pid)
                            } else {
                                process_group_alive(pid)
                            };
                        if exited && !pg_alive && !*reaped {
                            *reaped = guard.reaped || guard.try_wait().is_some();
                        }
                        (exited, pg_alive)
                    };
                    let fg_group_alive =
                        live_fg.is_some_and(|fg| fg != pid && process_group_alive(fg));
                    if child_exited && !pid_group_alive && !fg_group_alive {
                        return true;
                    }
                    if Instant::now() >= deadline {
                        return false;
                    }
                    thread::sleep(DROP_POLL_INTERVAL);
                }
            };

            if !wait_for_teardown(&mut already_reaped, DROP_SIGHUP_GRACE, false) {
                {
                    let child = self.child.lock().unwrap_or_else(PoisonError::into_inner);
                    already_reaped = child.reaped;
                    let live_fg = live_fg_pgid(master_fd);
                    let targets = collect_drop_signal_targets(child.pid, already_reaped, live_fg);
                    dispatch_signals(targets, libc::SIGKILL);
                }
                let _ = wait_for_teardown(&mut already_reaped, DROP_SIGKILL_GRACE, true);
            }
        }

        if let Some(handle) = self.reader_thread.take() {
            let _ = handle.join();
        }
    }
}
