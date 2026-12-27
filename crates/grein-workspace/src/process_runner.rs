use std::io::{self, Read};
#[cfg(unix)]
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{mpsc, Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use wait_timeout::ChildExt;

pub(crate) const GIT_SCRUB_ENV_VARS: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_CONFIG",
    "GIT_CONFIG_PARAMETERS",
    "GIT_CONFIG_COUNT",
    "GIT_CONFIG_GLOBAL",
    "GIT_CONFIG_SYSTEM",
    "GIT_CONFIG_NOSYSTEM",
    "GIT_EXEC_PATH",
    "GIT_EXTERNAL_DIFF",
    "GIT_PAGER",
    "GIT_SSH",
    "GIT_SSH_COMMAND",
    "GIT_ASKPASS",
    "GIT_TEMPLATE_DIR",
    "GIT_NAMESPACE",
    "GIT_REPLACE_REF_BASE",
    "GIT_NO_REPLACE_OBJECTS",
];

fn scrub_git_env_from(cmd: &mut Command, keys: impl IntoIterator<Item = std::ffi::OsString>) {
    for var in GIT_SCRUB_ENV_VARS {
        cmd.env_remove(var);
    }
    for key in keys {
        let name = key.to_string_lossy();
        if name.starts_with("GIT_CONFIG_KEY_") || name.starts_with("GIT_CONFIG_VALUE_") {
            cmd.env_remove(&key);
        }
    }
}

pub(crate) fn scrub_git_env(cmd: &mut Command) {
    scrub_git_env_from(cmd, std::env::vars_os().map(|(key, _)| key));
}

pub(crate) const DEFAULT_MAX_OUTPUT_BYTES: usize = 16 * 1024 * 1024;
const DEFAULT_KILL_REAP_TIMEOUT: Duration = Duration::from_millis(500);
const DEFAULT_PIPE_DRAIN_TIMEOUT: Duration = Duration::from_millis(250);
const DEFAULT_TIMEOUT_DRAIN_TIMEOUT: Duration = Duration::from_millis(100);

#[derive(Debug, Clone)]
pub(crate) struct ProcessRunOptions {
    pub timeout: Option<Duration>,
    pub max_output_bytes: usize,
    pub isolate_process_group: bool,
    pub kill_reap_timeout: Duration,
    pub stdout_drain_timeout: Option<Duration>,
    pub stderr_drain_timeout: Option<Duration>,
    pub timeout_drain_timeout: Duration,
    pub collect_stdout_on_failure: bool,
}

impl Default for ProcessRunOptions {
    fn default() -> Self {
        Self {
            timeout: None,
            max_output_bytes: DEFAULT_MAX_OUTPUT_BYTES,
            isolate_process_group: false,
            kill_reap_timeout: DEFAULT_KILL_REAP_TIMEOUT,
            stdout_drain_timeout: Some(DEFAULT_PIPE_DRAIN_TIMEOUT),
            stderr_drain_timeout: Some(DEFAULT_PIPE_DRAIN_TIMEOUT),
            timeout_drain_timeout: DEFAULT_TIMEOUT_DRAIN_TIMEOUT,
            collect_stdout_on_failure: true,
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct ProcessOutput {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub stdout_truncated: bool,
    #[cfg_attr(not(test), allow(dead_code))]
    pub stderr_truncated: bool,
}

#[derive(Debug)]
pub(crate) enum ProcessError {
    Spawn(io::Error),
    Wait(io::Error),
    Timeout(Duration),
    PipeRead(io::Error),
}

impl std::fmt::Display for ProcessError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Spawn(err) | Self::Wait(err) | Self::PipeRead(err) => write!(f, "{err}"),
            Self::Timeout(duration) => {
                write!(f, "timed out after {}ms", duration.as_millis())
            }
        }
    }
}

fn read_bounded<R: Read>(
    reader: &mut R,
    max_bytes: usize,
    out: &Mutex<Vec<u8>>,
) -> io::Result<bool> {
    let mut buf = [0u8; 8192];
    let mut truncated = false;
    loop {
        match reader.read(&mut buf) {
            Ok(0) => return Ok(truncated),
            Ok(n) => {
                let mut guard = out.lock().unwrap_or_else(PoisonError::into_inner);
                if guard.len() < max_bytes {
                    let take = (max_bytes - guard.len()).min(n);
                    guard.extend_from_slice(&buf[..take]);
                    if take < n {
                        truncated = true;
                    }
                } else if n > 0 {
                    truncated = true;
                }
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
}

struct PipeReaderHandle {
    handle: JoinHandle<()>,
    rx: mpsc::Receiver<io::Result<bool>>,
    captured: Arc<Mutex<Vec<u8>>>,
}

fn spawn_pipe_reader<R: Read + Send + 'static>(
    pipe: Option<R>,
    max_bytes: usize,
) -> Option<PipeReaderHandle> {
    let mut reader = pipe?;
    let (tx, rx) = mpsc::sync_channel(1);
    let captured = Arc::new(Mutex::new(Vec::new()));
    let captured_ref = Arc::clone(&captured);
    let handle = thread::spawn(move || {
        let res = read_bounded(&mut reader, max_bytes, &captured_ref);
        let _ = tx.send(res);
    });
    Some(PipeReaderHandle {
        handle,
        rx,
        captured,
    })
}

fn collect_pipe(
    reader: Option<PipeReaderHandle>,
    timeout: Option<Duration>,
) -> Result<(Vec<u8>, bool), ProcessError> {
    let Some(PipeReaderHandle {
        handle,
        rx,
        captured,
    }) = reader
    else {
        return Ok((Vec::new(), false));
    };
    let take_captured = || {
        let mut guard = captured.lock().unwrap_or_else(PoisonError::into_inner);
        std::mem::take(&mut *guard)
    };
    match timeout {
        Some(limit) => match rx.recv_timeout(limit) {
            Ok(Ok(truncated)) => {
                let _ = handle.join();
                Ok((take_captured(), truncated))
            }
            Ok(Err(err)) => Err(ProcessError::PipeRead(err)),
            Err(mpsc::RecvTimeoutError::Timeout) => Ok((take_captured(), true)),
            Err(mpsc::RecvTimeoutError::Disconnected) => Ok((take_captured(), true)),
        },
        None => match rx.recv() {
            Ok(Ok(truncated)) => {
                let _ = handle.join();
                Ok((take_captured(), truncated))
            }
            Ok(Err(err)) => Err(ProcessError::PipeRead(err)),
            Err(_) => Ok((take_captured(), true)),
        },
    }
}

fn terminate_and_drain_bounded(
    child: &mut Child,
    isolate_process_group: bool,
    reap_timeout: Duration,
    drain_timeout: Duration,
    stdout_reader: Option<PipeReaderHandle>,
    stderr_reader: Option<PipeReaderHandle>,
) {
    #[cfg(unix)]
    if isolate_process_group {
        if let Ok(pid) = libc::pid_t::try_from(child.id()) {
            if pid > 1 {
                // SAFETY: `cmd` was spawned with `process_group(0)` when
                // `isolate_process_group` is true, so `pid` is its own process group leader.
                // `pid > 1` guarantees `-pid` never targets process group 0 or all processes (-1),
                // and `child` has not yet been reaped so its PID/PGID cannot be recycled.
                unsafe {
                    libc::kill(-pid, libc::SIGKILL);
                }
            }
        }
    }
    #[cfg(not(unix))]
    let _ = isolate_process_group;

    let _ = child.kill();
    let _ = child.wait_timeout(reap_timeout);

    if let Some(reader) = stdout_reader {
        let _ = reader.rx.recv_timeout(drain_timeout);
    }
    if let Some(reader) = stderr_reader {
        let _ = reader.rx.recv_timeout(drain_timeout);
    }
}

pub(crate) fn run_command(
    mut cmd: Command,
    options: &ProcessRunOptions,
) -> Result<ProcessOutput, ProcessError> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(unix)]
    if options.isolate_process_group {
        cmd.process_group(0);
    }

    let mut child = cmd.spawn().map_err(ProcessError::Spawn)?;
    let stdout_reader = spawn_pipe_reader(child.stdout.take(), options.max_output_bytes);
    let stderr_reader = spawn_pipe_reader(child.stderr.take(), options.max_output_bytes);

    let status = match options.timeout {
        Some(limit) => match child.wait_timeout(limit) {
            Ok(Some(status)) => status,
            Ok(None) => {
                terminate_and_drain_bounded(
                    &mut child,
                    options.isolate_process_group,
                    options.kill_reap_timeout,
                    options.timeout_drain_timeout,
                    stdout_reader,
                    stderr_reader,
                );
                return Err(ProcessError::Timeout(limit));
            }
            Err(err) => {
                terminate_and_drain_bounded(
                    &mut child,
                    options.isolate_process_group,
                    options.kill_reap_timeout,
                    options.timeout_drain_timeout,
                    stdout_reader,
                    stderr_reader,
                );
                return Err(ProcessError::Wait(err));
            }
        },
        None => match child.wait() {
            Ok(status) => status,
            Err(err) => {
                terminate_and_drain_bounded(
                    &mut child,
                    options.isolate_process_group,
                    options.kill_reap_timeout,
                    options.timeout_drain_timeout,
                    stdout_reader,
                    stderr_reader,
                );
                return Err(ProcessError::Wait(err));
            }
        },
    };

    let drain_started = Instant::now();
    let (stderr, stderr_truncated) = collect_pipe(stderr_reader, options.stderr_drain_timeout)?;
    if !status.success() && !options.collect_stdout_on_failure {
        return Ok(ProcessOutput {
            status,
            stdout: Vec::new(),
            stderr,
            stdout_truncated: false,
            stderr_truncated,
        });
    }

    let remaining_stdout_timeout = options
        .stdout_drain_timeout
        .map(|limit| limit.saturating_sub(drain_started.elapsed()));
    let (stdout, stdout_truncated) = collect_pipe(stdout_reader, remaining_stdout_timeout)?;
    Ok(ProcessOutput {
        status,
        stdout,
        stderr,
        stdout_truncated,
        stderr_truncated,
    })
}

#[cfg(test)]
mod tests {
    use super::{run_command, ProcessRunOptions};
    use std::process::Command;
    use std::time::{Duration, Instant};

    #[cfg(unix)]
    #[test]
    fn default_options_bound_pipe_drain_on_normal_exit_with_orphan_fd() {
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", "sleep 5 & echo ORPHAN_OK; echo PID=$!; exit 0"]);

        let started = Instant::now();
        let out = run_command(cmd, &ProcessRunOptions::default())
            .expect("default options must bound pipe drain and return captured stdout");
        let elapsed = started.elapsed();

        assert!(
            elapsed < Duration::from_secs(2),
            "default ProcessRunOptions hung waiting on orphan pipe FD: {elapsed:?}"
        );
        assert!(out.status.success());
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            stdout.contains("ORPHAN_OK"),
            "stdout missing child output: {stdout:?}"
        );
        if let Some(pid) = stdout
            .lines()
            .find_map(|l| l.strip_prefix("PID="))
            .and_then(|s| s.trim().parse::<libc::pid_t>().ok())
        {
            if pid > 1 {
                // SAFETY: `pid > 1` comes from the backgrounded `sleep` spawned by this test
                // command, targeting only that single process for teardown.
                unsafe {
                    libc::kill(pid, libc::SIGKILL);
                }
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn reports_stdout_and_stderr_truncation_flags() {
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", "printf '0123456789'; printf 'abcdefghij' >&2"]);
        let opts = ProcessRunOptions {
            max_output_bytes: 5,
            ..ProcessRunOptions::default()
        };
        let out = run_command(cmd, &opts).expect("run bounded command");
        assert!(out.status.success());
        assert_eq!(out.stdout, b"01234");
        assert_eq!(out.stderr, b"abcde");
        assert!(out.stdout_truncated);
        assert!(out.stderr_truncated);

        let mut exact_cmd = Command::new("/bin/sh");
        exact_cmd.args(["-c", "printf '12345'; printf 'abcde' >&2"]);
        let exact = run_command(exact_cmd, &opts).expect("run exact command");
        assert!(!exact.stdout_truncated);
        assert!(!exact.stderr_truncated);
    }

    #[test]
    fn scrub_git_env_removes_static_and_dynamic_config_vars() {
        use super::scrub_git_env_from;
        use std::ffi::{OsStr, OsString};

        const REQUIRED_STATIC_VARS: &[&str] = &[
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_COMMON_DIR",
            "GIT_INDEX_FILE",
            "GIT_OBJECT_DIRECTORY",
            "GIT_ALTERNATE_OBJECT_DIRECTORIES",
            "GIT_CONFIG",
            "GIT_CONFIG_PARAMETERS",
            "GIT_CONFIG_COUNT",
            "GIT_CONFIG_GLOBAL",
            "GIT_CONFIG_SYSTEM",
            "GIT_CONFIG_NOSYSTEM",
            "GIT_EXEC_PATH",
            "GIT_EXTERNAL_DIFF",
            "GIT_PAGER",
            "GIT_SSH",
            "GIT_SSH_COMMAND",
            "GIT_ASKPASS",
            "GIT_TEMPLATE_DIR",
            "GIT_NAMESPACE",
            "GIT_REPLACE_REF_BASE",
            "GIT_NO_REPLACE_OBJECTS",
        ];

        let mut cmd = Command::new("git");
        cmd.env("GIT_EXEC_PATH", "/evil")
            .env("GIT_CONFIG_KEY_0", "core.pager")
            .env("GIT_CONFIG_VALUE_0", "evil")
            .env("KEEP_ME", "ok");
        scrub_git_env_from(
            &mut cmd,
            [
                OsString::from("GIT_CONFIG_KEY_0"),
                OsString::from("GIT_CONFIG_VALUE_0"),
                OsString::from("KEEP_ME"),
            ],
        );
        let envs: std::collections::HashMap<&OsStr, Option<&OsStr>> = cmd.get_envs().collect();
        for var in REQUIRED_STATIC_VARS {
            assert_eq!(
                envs.get(OsStr::new(var)),
                Some(&None),
                "missing removal for {var}"
            );
        }
        assert_eq!(envs.get(OsStr::new("GIT_CONFIG_KEY_0")), Some(&None));
        assert_eq!(envs.get(OsStr::new("GIT_CONFIG_VALUE_0")), Some(&None));
        assert_eq!(
            envs.get(OsStr::new("KEEP_ME")),
            Some(&Some(OsStr::new("ok")))
        );
    }

    #[test]
    fn collect_pipe_reports_truncated_on_timeout_and_disconnect() {
        use super::{collect_pipe, PipeReaderHandle};
        use std::sync::{mpsc, Arc, Mutex};
        use std::thread;

        let (release_tx, release_rx) = mpsc::channel::<()>();
        let (_tx, rx) = mpsc::sync_channel(1);
        let captured = Arc::new(Mutex::new(b"partial".to_vec()));
        let handle = thread::spawn(move || {
            let _ = release_rx.recv();
        });
        let (bytes, truncated) = collect_pipe(
            Some(PipeReaderHandle {
                handle,
                rx,
                captured,
            }),
            Some(Duration::from_millis(20)),
        )
        .expect("timeout should not error");
        let _ = release_tx.send(());
        assert_eq!(bytes, b"partial");
        assert!(truncated);

        let (drop_tx, drop_rx) = mpsc::sync_channel(1);
        drop(drop_tx);
        let (bytes, truncated) = collect_pipe(
            Some(PipeReaderHandle {
                handle: thread::spawn(|| {}),
                rx: drop_rx,
                captured: Arc::new(Mutex::new(b"eof".to_vec())),
            }),
            Some(Duration::from_millis(50)),
        )
        .expect("disconnect should not error");
        assert_eq!(bytes, b"eof");
        assert!(truncated);
    }

    #[test]
    fn collect_pipe_reports_truncated_on_unbounded_disconnect() {
        use super::{collect_pipe, PipeReaderHandle};
        use std::sync::{mpsc, Arc, Mutex};
        use std::thread;

        let (drop_tx, drop_rx) = mpsc::sync_channel(1);
        drop(drop_tx);
        let (bytes, truncated) = collect_pipe(
            Some(PipeReaderHandle {
                handle: thread::spawn(|| {}),
                rx: drop_rx,
                captured: Arc::new(Mutex::new(b"eof-unbounded".to_vec())),
            }),
            None,
        )
        .expect("unbounded disconnect should not error");
        assert_eq!(bytes, b"eof-unbounded");
        assert!(truncated);
    }
}
