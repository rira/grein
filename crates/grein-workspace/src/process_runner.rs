use std::io::{self, Read};
#[cfg(unix)]
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use wait_timeout::ChildExt;

pub(crate) const DEFAULT_MAX_OUTPUT_BYTES: usize = 16 * 1024 * 1024;
const DEFAULT_KILL_REAP_TIMEOUT: Duration = Duration::from_millis(500);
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
            stdout_drain_timeout: None,
            stderr_drain_timeout: None,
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
}

#[derive(Debug)]
pub(crate) enum ProcessError {
    Spawn(io::Error),
    Wait(io::Error),
    Timeout(Duration),
    PipeRead(io::Error),
    PipeDrainTimeout(Duration),
}

impl std::fmt::Display for ProcessError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Spawn(err) | Self::Wait(err) | Self::PipeRead(err) => write!(f, "{err}"),
            Self::Timeout(duration) => {
                write!(f, "timed out after {}ms", duration.as_millis())
            }
            Self::PipeDrainTimeout(duration) => {
                write!(
                    f,
                    "timed out draining command output after {}ms",
                    duration.as_millis()
                )
            }
        }
    }
}

fn read_bounded<R: Read>(reader: &mut R, max_bytes: usize) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => return Ok(out),
            Ok(n) => {
                if out.len() < max_bytes {
                    let take = (max_bytes - out.len()).min(n);
                    out.extend_from_slice(&buf[..take]);
                }
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
}

struct PipeReaderHandle {
    handle: JoinHandle<()>,
    rx: mpsc::Receiver<io::Result<Vec<u8>>>,
}

fn spawn_pipe_reader<R: Read + Send + 'static>(
    pipe: Option<R>,
    max_bytes: usize,
) -> Option<PipeReaderHandle> {
    let mut reader = pipe?;
    let (tx, rx) = mpsc::sync_channel(1);
    let handle = thread::spawn(move || {
        let res = read_bounded(&mut reader, max_bytes);
        let _ = tx.send(res);
    });
    Some(PipeReaderHandle { handle, rx })
}

fn collect_pipe(
    reader: Option<PipeReaderHandle>,
    timeout: Option<Duration>,
) -> Result<Vec<u8>, ProcessError> {
    let Some(PipeReaderHandle { handle, rx }) = reader else {
        return Ok(Vec::new());
    };
    let res = match timeout {
        Some(limit) => match rx.recv_timeout(limit) {
            Ok(res) => res,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                return Err(ProcessError::PipeDrainTimeout(limit));
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(Vec::new()),
        },
        None => {
            let res = match rx.recv() {
                Ok(res) => res,
                Err(_) => Ok(Vec::new()),
            };
            let _ = handle.join();
            return res.map_err(ProcessError::PipeRead);
        }
    };
    if res.is_ok() {
        let _ = handle.join();
    }
    res.map_err(ProcessError::PipeRead)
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
            if pid > 0 {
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

    let stderr = collect_pipe(stderr_reader, options.stderr_drain_timeout).unwrap_or_default();
    if !status.success() && !options.collect_stdout_on_failure {
        return Ok(ProcessOutput {
            status,
            stdout: Vec::new(),
            stderr,
        });
    }

    let stdout = collect_pipe(stdout_reader, options.stdout_drain_timeout)?;
    Ok(ProcessOutput {
        status,
        stdout,
        stderr,
    })
}
