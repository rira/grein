#[path = "shell_vt.rs"]
mod shell_vt;

#[cfg(unix)]
use std::fs::File;
use std::io::{self, Read};
#[cfg(unix)]
use std::os::fd::{AsRawFd, OwnedFd};
#[cfg(unix)]
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
#[cfg(unix)]
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use wait_timeout::ChildExt;

const TRUNCATED_SUFFIX: &str = "\n...[truncated]";
const TIMEOUT_DRAIN_WAIT: Duration = Duration::from_millis(50);
const PTY_EXIT_DRAIN_WAIT: Duration = Duration::from_millis(250);
const DEFAULT_LS_COLORS: &str =
    "di=01;34:ln=01;36:pi=33:so=01;35:bd=01;33:cd=01;33:or=01;31:ex=01;32:";
#[cfg(target_os = "macos")]
const DEFAULT_MACOS_LSCOLORS: &str = "ExFxBxDxCxegedabagacad";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellCommandOutput {
    pub command: String,
    pub stdout: String,
    pub stderr: String,
    pub exit_code: i32,
    pub timed_out: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShellExecOptions {
    pub interactive: bool,
    pub rc_file: Option<PathBuf>,
}

struct OutputCapture {
    limit: usize,
    bytes: Vec<u8>,
    exceeded: bool,
    normalize_crlf: bool,
    pending_cr: bool,
}

impl OutputCapture {
    fn new(limit: usize, normalize_crlf: bool) -> Self {
        Self {
            limit,
            bytes: Vec::new(),
            exceeded: false,
            normalize_crlf,
            pending_cr: false,
        }
    }

    fn push_raw_byte(&mut self, byte: u8) {
        let cap = self.limit.saturating_add(1);
        if self.bytes.len() < cap {
            self.bytes.push(byte);
        } else {
            self.exceeded = true;
        }
    }

    fn push_raw_slice(&mut self, chunk: &[u8]) {
        let cap = self.limit.saturating_add(1);
        if self.bytes.len() < cap {
            let remaining = cap - self.bytes.len();
            let take = remaining.min(chunk.len());
            self.bytes.extend_from_slice(&chunk[..take]);
            if chunk.len() > take {
                self.exceeded = true;
            }
        } else if !chunk.is_empty() {
            self.exceeded = true;
        }
    }

    fn push(&mut self, chunk: &[u8]) {
        if !self.normalize_crlf {
            self.push_raw_slice(chunk);
            return;
        }
        for &b in chunk {
            if self.pending_cr {
                if b == b'\n' {
                    self.pending_cr = false;
                    self.push_raw_byte(b'\n');
                } else if b == b'\r' {
                    self.push_raw_byte(b'\r');
                } else {
                    self.pending_cr = false;
                    self.push_raw_byte(b'\r');
                    self.push_raw_byte(b);
                }
            } else if b == b'\r' {
                self.pending_cr = true;
            } else {
                self.push_raw_byte(b);
            }
        }
    }

    fn finalize(&mut self) {
        if self.pending_cr {
            self.pending_cr = false;
            self.push_raw_byte(b'\r');
        }
    }

    fn format_output(&mut self) -> String {
        self.finalize();
        let text = String::from_utf8_lossy(&self.bytes);
        if text.len() <= self.limit && !self.exceeded {
            return text.into_owned();
        }
        let mut end = self.limit.min(text.len());
        while end > 0 && !text.is_char_boundary(end) {
            end -= 1;
        }
        let mut out = String::with_capacity(end + TRUNCATED_SUFFIX.len());
        out.push_str(&text[..end]);
        out.push_str(TRUNCATED_SUFFIX);
        out
    }
}

enum CaptureSink {
    Raw(OutputCapture),
    #[cfg(unix)]
    PtyVt(Box<shell_vt::ShellVtCapture>),
}

impl CaptureSink {
    fn push(&mut self, chunk: &[u8]) {
        match self {
            Self::Raw(capture) => capture.push(chunk),
            #[cfg(unix)]
            Self::PtyVt(capture) => capture.push(chunk),
        }
    }

    fn format_output(&mut self) -> String {
        match self {
            Self::Raw(capture) => capture.format_output(),
            #[cfg(unix)]
            Self::PtyVt(capture) => capture.format_output(TRUNCATED_SUFFIX),
        }
    }
}

struct PipeReader {
    capture: Arc<Mutex<CaptureSink>>,
    done_rx: mpsc::Receiver<()>,
    handle: Option<JoinHandle<()>>,
    #[cfg(unix)]
    wake_write: Option<OwnedFd>,
    #[cfg(unix)]
    shutdown: Arc<AtomicBool>,
}

impl PipeReader {
    fn spawn<R: Read + Send + 'static>(
        pipe: Option<R>,
        limit: usize,
        normalize_crlf: bool,
    ) -> Self {
        let capture = Arc::new(Mutex::new(CaptureSink::Raw(OutputCapture::new(
            limit,
            normalize_crlf,
        ))));
        let (done_tx, done_rx) = mpsc::channel();
        let handle = match pipe {
            Some(mut reader) => {
                let capture_ref = Arc::clone(&capture);
                Some(thread::spawn(move || {
                    let mut buf = [0u8; 4096];
                    loop {
                        match reader.read(&mut buf) {
                            Ok(0) => break,
                            Ok(n) => {
                                if let Ok(mut guard) = capture_ref.lock() {
                                    guard.push(&buf[..n]);
                                }
                            }
                            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                            Err(_) => break,
                        }
                    }
                    let _ = done_tx.send(());
                }))
            }
            None => {
                let _ = done_tx.send(());
                None
            }
        };
        Self {
            capture,
            done_rx,
            handle,
            #[cfg(unix)]
            wake_write: None,
            #[cfg(unix)]
            shutdown: Arc::new(AtomicBool::new(false)),
        }
    }

    #[cfg(unix)]
    fn spawn_pty(
        master_fd: OwnedFd,
        mut keepalive: Option<File>,
        wake_read: OwnedFd,
        wake_write: OwnedFd,
        limit: usize,
    ) -> Self {
        let capture = Arc::new(Mutex::new(CaptureSink::PtyVt(Box::new(
            shell_vt::ShellVtCapture::new(limit),
        ))));
        let (done_tx, done_rx) = mpsc::channel();
        let shutdown = Arc::new(AtomicBool::new(false));
        let capture_ref = Arc::clone(&capture);
        let shutdown_ref = Arc::clone(&shutdown);
        let handle = Some(thread::spawn(move || {
            let mut wake_read = Some(wake_read);
            let mut buf = [0u8; 4096];
            loop {
                let wake_poll_fd = wake_read.as_ref().map_or(-1, AsRawFd::as_raw_fd);
                let wake_events = if wake_read.is_some() { libc::POLLIN } else { 0 };
                let mut fds = [
                    libc::pollfd {
                        fd: master_fd.as_raw_fd(),
                        events: libc::POLLIN,
                        revents: 0,
                    },
                    libc::pollfd {
                        fd: wake_poll_fd,
                        events: wake_events,
                        revents: 0,
                    },
                ];
                let prc = unsafe {
                    libc::poll(
                        fds.as_mut_ptr(),
                        fds.len() as libc::nfds_t,
                        crate::pty_session::unix::POLL_TIMEOUT_MS,
                    )
                };
                if prc < 0 {
                    if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                        continue;
                    }
                    break;
                }

                let mut hit_eof = false;
                loop {
                    let n = unsafe {
                        libc::read(master_fd.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len())
                    };
                    if n > 0 {
                        if let Ok(mut guard) = capture_ref.lock() {
                            guard.push(&buf[..n as usize]);
                        }
                        continue;
                    }
                    if n == 0 {
                        hit_eof = true;
                        break;
                    }
                    let err = io::Error::last_os_error();
                    match err.kind() {
                        io::ErrorKind::Interrupted => continue,
                        io::ErrorKind::WouldBlock => break,
                        _ => {
                            hit_eof = true;
                            break;
                        }
                    }
                }

                if hit_eof {
                    break;
                }

                if (fds[1].revents
                    & (libc::POLLIN | libc::POLLHUP | libc::POLLERR | libc::POLLNVAL))
                    != 0
                {
                    wake_read = None;
                    if keepalive.take().is_some() {
                        continue;
                    }
                }

                if keepalive.is_none()
                    && ((fds[0].revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL)) != 0
                        || shutdown_ref.load(Ordering::Acquire))
                {
                    break;
                }
            }
            let _ = done_tx.send(());
        }));
        Self {
            capture,
            done_rx,
            handle,
            wake_write: Some(wake_write),
            shutdown,
        }
    }

    fn signal_child_exited(&mut self) {
        #[cfg(unix)]
        if let Some(wake_write) = self.wake_write.take() {
            let byte = [1u8; 1];
            let _ = unsafe {
                libc::write(wake_write.as_raw_fd(), byte.as_ptr().cast(), byte.len())
            };
            drop(wake_write);
        }
    }

    fn finish_until(mut self, drain_deadline: Option<Instant>) -> String {
        let finished = match drain_deadline {
            None => true,
            Some(deadline) => {
                let wait = deadline.saturating_duration_since(Instant::now());
                self.done_rx.recv_timeout(wait).is_ok()
            }
        };
        if finished {
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
        } else {
            #[cfg(unix)]
            {
                self.shutdown.store(true, Ordering::Release);
                self.signal_child_exited();
            }
        }
        self.capture
            .lock()
            .map(|mut guard| guard.format_output())
            .unwrap_or_default()
    }
}

impl Drop for PipeReader {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            self.shutdown.store(true, Ordering::Release);
            self.signal_child_exited();
        }
    }
}

fn resolve_shell(shell_override: Option<&str>) -> String {
    #[cfg(unix)]
    {
        crate::pty_session::unix::resolve_shell(shell_override)
    }
    #[cfg(not(unix))]
    {
        if let Some(shell) = shell_override.filter(|s| !s.trim().is_empty()) {
            return shell.to_string();
        }
        if let Ok(shell) = std::env::var("SHELL") {
            if !shell.trim().is_empty() {
                return shell;
            }
        }
        "sh".to_string()
    }
}

fn exit_status_code(status: ExitStatus) -> i32 {
    #[cfg(unix)]
    {
        crate::pty_session::unix::exit_status_code(status)
    }
    #[cfg(not(unix))]
    {
        status.code().unwrap_or(-1)
    }
}

fn shell_stem_lower(shell: &str) -> Option<String> {
    Path::new(shell.trim())
        .file_stem()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
}

fn is_posix_shell(shell: &str) -> bool {
    let Some(stem) = shell_stem_lower(shell) else {
        return false;
    };
    matches!(
        stem.as_str(),
        "sh" | "bash" | "zsh" | "dash" | "ash" | "ksh" | "mksh"
    )
}

fn is_zsh_shell(shell: &str) -> bool {
    shell_stem_lower(shell).as_deref() == Some("zsh")
}

fn is_bash_shell(shell: &str) -> bool {
    shell_stem_lower(shell).as_deref() == Some("bash")
}

fn shell_command_args(shell: &str, interactive: bool) -> &'static [&'static str] {
    if !interactive {
        return &["-c"];
    }
    match shell_stem_lower(shell).as_deref() {
        Some("zsh") => &["-i", "+m", "-o", "no_zle", "-c"],
        Some("bash") => &["-i", "+m", "-c"],
        Some("fish") => &["-i", "-c"],
        _ => &["-c"],
    }
}

fn is_env_assignment(token: &str) -> bool {
    let Some((name, _)) = token.split_once('=') else {
        return false;
    };
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn is_shell_builtin_or_keyword(word: &str) -> bool {
    const BUILTINS: &[&str] = &[
        "cd", "echo", "export", "unset", "set", "eval", "exec", "exit", "source", ".", "test",
        "[", "[[", "if", "for", "while", "until", "case", "true", "false", "pwd", "printf", "read",
        "shift", "trap", "umask", "wait", "type", "command", "builtin", "alias", "unalias", "hash",
        "jobs", "fg", "bg", "kill", "local", "declare", "typeset", "readonly", "return", "break",
        "continue", "history", "ulimit", "times", "getopts", "pushd", "popd", "dirs", "shopt",
        "setopt", "unsetopt", "autoload", "emulate", "zmodload", "functions", "function", "time",
        "{", "(",
    ];
    BUILTINS.contains(&word)
}

fn should_auto_enable_interactive(command: &str) -> bool {
    let Some(token) = shlex::Shlex::new(command).find(|tok| !is_env_assignment(tok)) else {
        return false;
    };
    let first_word = token
        .split([';', '|', '&', '<', '>', '(', ')', '{'])
        .next()
        .unwrap_or("");
    if first_word.is_empty()
        || first_word.contains('/')
        || is_shell_builtin_or_keyword(first_word)
    {
        return false;
    }
    which::which(first_word).is_err()
}

pub trait ShellQuoter: Send + Sync {
    fn quote(&self, input: &str) -> String;
}

struct ShlexQuoter;

impl ShellQuoter for ShlexQuoter {
    fn quote(&self, input: &str) -> String {
        match shlex::try_quote(input) {
            Ok(quoted) => quoted.into_owned(),
            Err(_) => {
                let sanitized = input.replace('\0', "");
                shlex::try_quote(&sanitized)
                    .map(|q| q.into_owned())
                    .unwrap_or_else(|_| "''".to_string())
            }
        }
    }
}

fn posix_single_quote(input: &str) -> String {
    ShlexQuoter.quote(input)
}

fn format_rc_source_path(rc_file: &Path) -> String {
    let raw = rc_file.to_string_lossy();
    if rc_file.is_relative() && !raw.contains('/') && !raw.contains('\\') {
        format!("./{raw}")
    } else {
        raw.into_owned()
    }
}

fn resolve_default_shellrc_path_from_env(
    xdg_config_home: Option<&str>,
    home: Option<&str>,
) -> Option<PathBuf> {
    if let Some(xdg) = xdg_config_home.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(PathBuf::from(xdg).join("grein").join("shellrc"));
    }
    if let Some(home) = home.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(
            PathBuf::from(home)
                .join(".config")
                .join("grein")
                .join("shellrc"),
        );
    }
    None
}

fn resolve_rc_file(cwd: &Path, options: &ShellExecOptions) -> Option<PathBuf> {
    if let Some(rc_path) = options.rc_file.as_deref() {
        let candidate = if rc_path.is_relative() {
            let cwd_candidate = cwd.join(rc_path);
            if cwd_candidate.is_file() {
                cwd_candidate
            } else if rc_path.is_file() {
                std::env::current_dir()
                    .map(|dir| dir.join(rc_path))
                    .unwrap_or_else(|_| rc_path.to_path_buf())
            } else {
                cwd_candidate
            }
        } else {
            rc_path.to_path_buf()
        };
        return candidate.is_file().then_some(candidate);
    }
    let xdg_config = std::env::var("XDG_CONFIG_HOME").ok();
    let home = std::env::var("HOME").ok();
    resolve_default_shellrc_path_from_env(xdg_config.as_deref(), home.as_deref())
        .filter(|path| path.is_file())
}

fn validate_command(command: &str) -> io::Result<()> {
    if command.trim().is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "command must not be empty",
        ));
    }
    Ok(())
}

fn apply_color_env(cmd: &mut Command, is_pty: bool) {
    #[cfg(unix)]
    for &var in crate::pty_session::unix::SCRUBBED_TERMINAL_ENV_VARS {
        cmd.env_remove(var);
    }
    cmd.env("TERM", "xterm-256color")
        .env("COLORTERM", "truecolor")
        .env("GREIN", "1")
        .env("GREIN_BANG", "1")
        .env("CLICOLOR", "1")
        .env("FORCE_COLOR", "1")
        .env("CARGO_TERM_COLOR", "always")
        .env("GIT_PAGER", "cat")
        .env("PAGER", "cat");
    if is_pty {
        cmd.env_remove("CLICOLOR_FORCE");
    } else {
        cmd.env("CLICOLOR_FORCE", "1");
    }
    if std::env::var_os("LS_COLORS").is_none() {
        cmd.env("LS_COLORS", DEFAULT_LS_COLORS);
    }
    #[cfg(target_os = "macos")]
    if std::env::var_os("LSCOLORS").is_none() {
        cmd.env("LSCOLORS", DEFAULT_MACOS_LSCOLORS);
    }
}

fn default_color_wrappers(shell: &str) -> &'static str {
    #[cfg(target_os = "linux")]
    {
        if is_zsh_shell(shell) || is_bash_shell(shell) {
            "function ls { command ls --color=auto \"$@\"; }; function grep { command grep --color=auto \"$@\"; }"
        } else {
            "ls() { command ls --color=auto \"$@\"; }; grep() { command grep --color=auto \"$@\"; }"
        }
    }
    #[cfg(target_os = "macos")]
    {
        if is_zsh_shell(shell) || is_bash_shell(shell) {
            "function grep { command grep --color=auto \"$@\"; }"
        } else {
            "grep() { command grep --color=auto \"$@\"; }"
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = shell;
        ""
    }
}

fn build_pty_shell_script_with_options(
    shell: &str,
    command: &str,
    rc_file: Option<&Path>,
    interactive: bool,
) -> String {
    if !is_posix_shell(shell) {
        return command.to_string();
    }
    let interactive = interactive || should_auto_enable_interactive(command);
    let wrappers = default_color_wrappers(shell);
    if rc_file.is_none() && !interactive {
        if wrappers.is_empty() {
            return command.to_string();
        }
        return format!("{wrappers}; {command}");
    }
    let mut parts = Vec::new();
    if !wrappers.is_empty() {
        parts.push(wrappers.to_string());
    }
    if let Some(rc) = rc_file {
        parts.push(format!(
            ". {}",
            posix_single_quote(&format_rc_source_path(rc))
        ));
    }
    if is_zsh_shell(shell) {
        parts.push("setopt aliases".to_string());
    } else if is_bash_shell(shell) {
        parts.push("shopt -s expand_aliases".to_string());
    }
    let padded = format!(" {command}");
    parts.push(format!("eval {}", posix_single_quote(&padded)));
    parts.join("; ")
}

#[cfg(test)]
fn build_pty_shell_script(shell: &str, command: &str) -> String {
    build_pty_shell_script_with_options(shell, command, None, false)
}

#[cfg(unix)]
fn attach_session_isolation(cmd: &mut Command) {
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(io::Error::last_os_error());
            }
            crate::pty_session::unix::reset_child_signals()
        });
    }
}

fn strip_bash_job_control_warnings(stderr: String) -> String {
    let mut out = String::with_capacity(stderr.len());
    for line in stderr.split_inclusive('\n') {
        let trimmed = line.trim_end_matches(['\r', '\n']);
        let is_job_control_warn = trimmed.contains(": cannot set terminal process group")
            || trimmed.contains(": no job control in this shell");
        if !is_job_control_warn {
            out.push_str(line);
        }
    }
    out
}

fn wait_and_collect(
    mut child: Child,
    command: &str,
    mut stdout_reader: PipeReader,
    stderr_reader: PipeReader,
    timeout: Duration,
    normal_drain_wait: Option<Duration>,
    strip_bash_warnings: bool,
) -> io::Result<ShellCommandOutput> {
    let exit_status = child.wait_timeout(timeout)?;
    let filter_stderr = |stderr: String| {
        if strip_bash_warnings {
            strip_bash_job_control_warnings(stderr)
        } else {
            stderr
        }
    };

    if let Some(status) = exit_status {
        stdout_reader.signal_child_exited();
        let drain_deadline = normal_drain_wait.map(|wait| Instant::now() + wait);
        Ok(ShellCommandOutput {
            command: command.to_string(),
            stdout: stdout_reader.finish_until(drain_deadline),
            stderr: filter_stderr(stderr_reader.finish_until(drain_deadline)),
            exit_code: exit_status_code(status),
            timed_out: false,
        })
    } else {
        #[cfg(unix)]
        if let Ok(pid) = libc::pid_t::try_from(child.id()) {
            if pid > 0 {
                unsafe {
                    libc::kill(-pid, libc::SIGKILL);
                }
            }
        }
        let _ = child.kill();
        let _ = child.wait();
        stdout_reader.signal_child_exited();
        let drain_deadline = Instant::now() + TIMEOUT_DRAIN_WAIT;
        Ok(ShellCommandOutput {
            command: command.to_string(),
            stdout: stdout_reader.finish_until(Some(drain_deadline)),
            stderr: filter_stderr(stderr_reader.finish_until(Some(drain_deadline))),
            exit_code: -1,
            timed_out: true,
        })
    }
}

fn prepare_shell_invocation(
    cwd: &Path,
    shell: &str,
    command: &str,
    options: &ShellExecOptions,
) -> (&'static [&'static str], String, bool) {
    let interactive = options.interactive || should_auto_enable_interactive(command);
    let rc_file = resolve_rc_file(cwd, options);
    let script =
        build_pty_shell_script_with_options(shell, command, rc_file.as_deref(), interactive);
    (
        shell_command_args(shell, interactive),
        script,
        interactive && is_bash_shell(shell),
    )
}

fn run_pipe_command_with_options(
    cwd: &Path,
    command: &str,
    timeout: Duration,
    max_output_bytes: usize,
    shell_override: Option<&str>,
    with_color_env: bool,
    options: Option<&ShellExecOptions>,
) -> io::Result<ShellCommandOutput> {
    validate_command(command)?;

    let shell = resolve_shell(shell_override);
    let mut cmd = Command::new(&shell);
    let strip_bash_warnings = if let Some(opts) = options {
        let (args, script, strip) = prepare_shell_invocation(cwd, &shell, command, opts);
        cmd.args(args).arg(&script);
        strip
    } else {
        cmd.arg("-c").arg(command);
        false
    };
    cmd.current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if with_color_env {
        apply_color_env(&mut cmd, false);
    }
    #[cfg(unix)]
    attach_session_isolation(&mut cmd);

    let mut child = {
        #[cfg(unix)]
        let _spawn_guard = crate::pty_session::unix::lock_pty_spawn();
        cmd.spawn()?
    };
    let stdout_reader = PipeReader::spawn(child.stdout.take(), max_output_bytes, false);
    let stderr_reader = PipeReader::spawn(child.stderr.take(), max_output_bytes, false);
    wait_and_collect(
        child,
        command,
        stdout_reader,
        stderr_reader,
        timeout,
        Some(PTY_EXIT_DRAIN_WAIT),
        strip_bash_warnings,
    )
}

#[cfg(test)]
fn run_pipe_command(
    cwd: &Path,
    command: &str,
    timeout: Duration,
    max_output_bytes: usize,
    shell_override: Option<&str>,
    with_color_env: bool,
) -> io::Result<ShellCommandOutput> {
    run_pipe_command_with_options(
        cwd,
        command,
        timeout,
        max_output_bytes,
        shell_override,
        with_color_env,
        None,
    )
}

#[cfg(test)]
fn run_shell_command_with_color_pipes(
    cwd: &Path,
    command: &str,
    timeout: Duration,
    max_output_bytes: usize,
) -> io::Result<ShellCommandOutput> {
    run_pipe_command_with_options(cwd, command, timeout, max_output_bytes, None, true, None)
}

pub fn run_shell_command_with_pty_and_options_blocking(
    cwd: &Path,
    command: &str,
    timeout: Duration,
    max_output_bytes: usize,
    shell_override: Option<&str>,
    options: &ShellExecOptions,
) -> io::Result<ShellCommandOutput> {
    validate_command(command)?;

    #[cfg(unix)]
    {
        let (master_fd, slave_keepalive, wake_read, wake_write, strip_bash_warnings, mut child) = {
            let spawn_guard = crate::pty_session::unix::lock_pty_spawn();
            let (master_fd, slave_fd) = match crate::pty_session::unix::open_pty_pair(
                shell_vt::BANG_PTY_ROWS,
                shell_vt::BANG_PTY_COLS,
            ) {
                Ok(pair) => pair,
                Err(_) => {
                    drop(spawn_guard);
                    return run_pipe_command_with_options(
                        cwd,
                        command,
                        timeout,
                        max_output_bytes,
                        shell_override,
                        true,
                        Some(options),
                    );
                }
            };
            crate::pty_session::unix::set_nonblocking(master_fd.as_raw_fd())?;
            let (wake_read, wake_write) = crate::pty_session::unix::create_wake_pipe()?;
            let slave_file = File::from(slave_fd);
            let slave_keepalive = slave_file.try_clone().ok();
            let shell = resolve_shell(shell_override);
            let (args, script, strip_bash_warnings) =
                prepare_shell_invocation(cwd, &shell, command, options);
            let mut cmd = Command::new(&shell);
            cmd.args(args)
                .arg(&script)
                .current_dir(cwd)
                .stdin(Stdio::null())
                .stdout(Stdio::from(slave_file))
                .stderr(Stdio::piped());
            apply_color_env(&mut cmd, true);
            attach_session_isolation(&mut cmd);
            let spawn_result = cmd.spawn();
            drop(cmd);
            (
                master_fd,
                slave_keepalive,
                wake_read,
                wake_write,
                strip_bash_warnings,
                spawn_result?,
            )
        };

        let stdout_reader = PipeReader::spawn_pty(
            master_fd,
            slave_keepalive,
            wake_read,
            wake_write,
            max_output_bytes,
        );
        let stderr_reader = PipeReader::spawn(child.stderr.take(), max_output_bytes, false);
        wait_and_collect(
            child,
            command,
            stdout_reader,
            stderr_reader,
            timeout,
            Some(PTY_EXIT_DRAIN_WAIT),
            strip_bash_warnings,
        )
    }

    #[cfg(not(unix))]
    {
        run_pipe_command_with_options(
            cwd,
            command,
            timeout,
            max_output_bytes,
            shell_override,
            true,
            Some(options),
        )
    }
}

pub fn run_shell_command_with_options_blocking(
    cwd: &Path,
    command: &str,
    timeout: Duration,
    max_output_bytes: usize,
    options: &ShellExecOptions,
) -> io::Result<ShellCommandOutput> {
    run_shell_command_with_pty_and_options_blocking(
        cwd,
        command,
        timeout,
        max_output_bytes,
        None,
        options,
    )
}

pub fn run_shell_command_with_pty_and_shell_blocking(
    cwd: &Path,
    command: &str,
    timeout: Duration,
    max_output_bytes: usize,
    shell_override: Option<&str>,
) -> io::Result<ShellCommandOutput> {
    run_shell_command_with_pty_and_options_blocking(
        cwd,
        command,
        timeout,
        max_output_bytes,
        shell_override,
        &ShellExecOptions::default(),
    )
}

pub fn run_shell_command_with_pty_blocking(
    cwd: &Path,
    command: &str,
    timeout: Duration,
    max_output_bytes: usize,
) -> io::Result<ShellCommandOutput> {
    run_shell_command_with_pty_and_shell_blocking(cwd, command, timeout, max_output_bytes, None)
}

pub fn run_shell_command_blocking(
    cwd: &Path,
    command: &str,
    timeout: Duration,
    max_output_bytes: usize,
) -> io::Result<ShellCommandOutput> {
    run_pipe_command_with_options(cwd, command, timeout, max_output_bytes, None, false, None)
}

#[cfg(test)]
#[path = "shell_tests.rs"]
mod tests;
