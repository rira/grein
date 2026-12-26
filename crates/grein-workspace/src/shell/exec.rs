#[cfg(unix)]
use std::fs::File;
use std::io;
#[cfg(unix)]
use std::os::fd::AsRawFd;
#[cfg(unix)]
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use wait_timeout::ChildExt;

use super::capture::PipeReader;
use super::dialect::{
    apply_color_env, build_pty_shell_script_with_options_and_env, is_bash_shell, resolve_rc_file,
    resolve_shell, shell_command_args, should_auto_enable_interactive_with_env,
    strip_bash_job_control_warnings,
};
#[cfg(unix)]
use super::shell_vt;

const TIMEOUT_DRAIN_WAIT: Duration = Duration::from_millis(50);
const PTY_EXIT_DRAIN_WAIT: Duration = Duration::from_millis(250);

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

#[derive(Debug, Clone, Default)]
pub(crate) struct ShellExecEnv {
    overrides: Vec<(String, Option<String>)>,
}

impl ShellExecEnv {
    #[cfg(test)]
    pub(crate) fn set(&mut self, key: impl Into<String>, value: impl Into<String>) -> &mut Self {
        self.overrides.push((key.into(), Some(value.into())));
        self
    }

    #[cfg(test)]
    pub(crate) fn remove(&mut self, key: impl Into<String>) -> &mut Self {
        self.overrides.push((key.into(), None));
        self
    }

    pub(crate) fn resolve(&self, key: &str) -> Option<String> {
        for (k, v) in self.overrides.iter().rev() {
            if k == key {
                return v.clone();
            }
        }
        std::env::var(key).ok()
    }

    pub(crate) fn has(&self, key: &str) -> bool {
        for (k, v) in self.overrides.iter().rev() {
            if k == key {
                return v.is_some();
            }
        }
        std::env::var_os(key).is_some()
    }

    pub(crate) fn apply_to_command(&self, cmd: &mut Command) {
        for (key, value) in &self.overrides {
            match value {
                Some(val) => {
                    cmd.env(key, val);
                }
                None => {
                    cmd.env_remove(key);
                }
            }
        }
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

fn validate_command(command: &str) -> io::Result<()> {
    if command.trim().is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "command must not be empty",
        ));
    }
    Ok(())
}

#[cfg(unix)]
fn attach_session_isolation(cmd: &mut Command) {
    // SAFETY: The closure runs post-fork in the child and calls only async-signal-safe
    // operations (`libc::setsid()` and `reset_child_signals()`, which invokes `sigemptyset`,
    // `sigprocmask`, and `signal`), with no heap allocation, locks, or unwinding.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(io::Error::last_os_error());
            }
            crate::pty_session::unix::reset_child_signals()
        });
    }
}

fn kill_and_reap_child(child: &mut Child) {
    #[cfg(unix)]
    if let Ok(pid) = libc::pid_t::try_from(child.id()) {
        if pid > 1 {
            // SAFETY: `child` was spawned with `attach_session_isolation`, which calls
            // `libc::setsid()` in `pre_exec`, making `pid` the leader of its own process group.
            // Checking `pid > 1` guarantees `-pid` targets only that group (never 0 or -1),
            // and `child` has not yet been reaped so its PID/PGID cannot be recycled.
            unsafe {
                libc::kill(-pid, libc::SIGKILL);
            }
        }
    }
    let _ = child.kill();
    let _ = child.wait_timeout(Duration::from_millis(500));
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
    let exit_status = match child.wait_timeout(timeout) {
        Ok(status) => status,
        Err(err) => {
            kill_and_reap_child(&mut child);
            return Err(err);
        }
    };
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
        kill_and_reap_child(&mut child);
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
    env: &ShellExecEnv,
) -> (&'static [&'static str], String, bool) {
    let interactive =
        options.interactive || should_auto_enable_interactive_with_env(command, env, cwd);
    let rc_file = resolve_rc_file(cwd, options, env);
    let script = build_pty_shell_script_with_options_and_env(
        shell,
        command,
        rc_file.as_deref(),
        interactive,
        env,
        cwd,
    );
    (
        shell_command_args(shell, interactive),
        script,
        interactive && is_bash_shell(shell),
    )
}

pub(crate) struct PipeCommandConfig<'a> {
    pub(crate) shell_override: Option<&'a str>,
    pub(crate) with_color_env: bool,
    pub(crate) options: Option<&'a ShellExecOptions>,
    pub(crate) env: &'a ShellExecEnv,
}

pub(crate) fn run_pipe_command_with_config(
    cwd: &Path,
    command: &str,
    timeout: Duration,
    max_output_bytes: usize,
    config: &PipeCommandConfig<'_>,
) -> io::Result<ShellCommandOutput> {
    validate_command(command)?;

    let shell = resolve_shell(config.shell_override, config.env);
    let mut cmd = Command::new(&shell);
    let strip_bash_warnings = if let Some(opts) = config.options {
        let (args, script, strip) =
            prepare_shell_invocation(cwd, &shell, command, opts, config.env);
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
    config.env.apply_to_command(&mut cmd);
    if config.with_color_env {
        apply_color_env(&mut cmd, false, config.env);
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
pub(super) fn run_pipe_command(
    cwd: &Path,
    command: &str,
    timeout: Duration,
    max_output_bytes: usize,
    shell_override: Option<&str>,
    with_color_env: bool,
) -> io::Result<ShellCommandOutput> {
    let default_env = ShellExecEnv::default();
    run_pipe_command_with_config(
        cwd,
        command,
        timeout,
        max_output_bytes,
        &PipeCommandConfig {
            shell_override,
            with_color_env,
            options: None,
            env: &default_env,
        },
    )
}

#[cfg(test)]
pub(super) fn run_shell_command_with_color_pipes(
    cwd: &Path,
    command: &str,
    timeout: Duration,
    max_output_bytes: usize,
) -> io::Result<ShellCommandOutput> {
    let default_env = ShellExecEnv::default();
    run_pipe_command_with_config(
        cwd,
        command,
        timeout,
        max_output_bytes,
        &PipeCommandConfig {
            shell_override: None,
            with_color_env: true,
            options: None,
            env: &default_env,
        },
    )
}

pub(crate) fn run_shell_command_with_pty_and_env_blocking(
    cwd: &Path,
    command: &str,
    timeout: Duration,
    max_output_bytes: usize,
    shell_override: Option<&str>,
    options: &ShellExecOptions,
    env: &ShellExecEnv,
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
                    return run_pipe_command_with_config(
                        cwd,
                        command,
                        timeout,
                        max_output_bytes,
                        &PipeCommandConfig {
                            shell_override,
                            with_color_env: true,
                            options: Some(options),
                            env,
                        },
                    );
                }
            };
            crate::pty_session::unix::set_nonblocking(master_fd.as_raw_fd())?;
            let (wake_read, wake_write) = crate::pty_session::unix::create_wake_pipe()?;
            let slave_file = File::from(slave_fd);
            let slave_keepalive = slave_file.try_clone().ok();
            let shell = resolve_shell(shell_override, env);
            let (args, script, strip_bash_warnings) =
                prepare_shell_invocation(cwd, &shell, command, options, env);
            let mut cmd = Command::new(&shell);
            cmd.args(args)
                .arg(&script)
                .current_dir(cwd)
                .stdin(Stdio::null())
                .stdout(Stdio::from(slave_file))
                .stderr(Stdio::piped());
            env.apply_to_command(&mut cmd);
            apply_color_env(&mut cmd, true, env);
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
        run_pipe_command_with_config(
            cwd,
            command,
            timeout,
            max_output_bytes,
            &PipeCommandConfig {
                shell_override,
                with_color_env: true,
                options: Some(options),
                env,
            },
        )
    }
}

pub fn run_shell_command_with_pty_and_options_blocking(
    cwd: &Path,
    command: &str,
    timeout: Duration,
    max_output_bytes: usize,
    shell_override: Option<&str>,
    options: &ShellExecOptions,
) -> io::Result<ShellCommandOutput> {
    run_shell_command_with_pty_and_env_blocking(
        cwd,
        command,
        timeout,
        max_output_bytes,
        shell_override,
        options,
        &ShellExecEnv::default(),
    )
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
    let default_env = ShellExecEnv::default();
    run_pipe_command_with_config(
        cwd,
        command,
        timeout,
        max_output_bytes,
        &PipeCommandConfig {
            shell_override: None,
            with_color_env: false,
            options: None,
            env: &default_env,
        },
    )
}
