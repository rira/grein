use std::io;
use std::path::Path;
use std::time::Duration;

use grein_core::port::dto::ShellCommandResult;

use crate::port::{ShellExecOptions, ShellExecutorPort};
use crate::shell::{
    run_shell_command_with_pty_and_env_blocking, ShellCommandOutput, ShellExecEnv,
};

/// PTY-backed implementation of [`ShellExecutorPort`].
#[derive(Debug, Default, Clone)]
pub struct PtyShellExecutor {
    env: ShellExecEnv,
}

impl PtyShellExecutor {
    pub fn new() -> Self {
        Self::default()
    }
}

fn to_shell_command_result(out: ShellCommandOutput) -> ShellCommandResult {
    ShellCommandResult {
        command: out.command,
        stdout: out.stdout,
        stderr: out.stderr,
        exit_code: out.exit_code,
        timed_out: out.timed_out,
    }
}

impl ShellExecutorPort for PtyShellExecutor {
    fn run_shell_command(
        &self,
        cwd: &Path,
        command: &str,
        timeout: Duration,
        max_output_bytes: usize,
    ) -> io::Result<ShellCommandResult> {
        let out = run_shell_command_with_pty_and_env_blocking(
            cwd,
            command,
            timeout,
            max_output_bytes,
            None,
            &ShellExecOptions::default(),
            &self.env,
        )?;
        Ok(to_shell_command_result(out))
    }

    fn run_shell_command_with_options(
        &self,
        cwd: &Path,
        command: &str,
        timeout: Duration,
        max_output_bytes: usize,
        options: &ShellExecOptions,
    ) -> io::Result<ShellCommandResult> {
        let out = run_shell_command_with_pty_and_env_blocking(
            cwd,
            command,
            timeout,
            max_output_bytes,
            None,
            options,
            &self.env,
        )?;
        Ok(to_shell_command_result(out))
    }
}
