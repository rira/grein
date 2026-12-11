use std::io;
use std::path::Path;
use std::time::Duration;

use grein_core::port::dto::ShellCommandResult;

pub use crate::shell::ShellExecOptions;

/// Outbound port for executing one-shot shell commands with bounded output and timeout.
pub trait ShellExecutorPort: Send + Sync {
    fn run_shell_command(
        &self,
        cwd: &Path,
        command: &str,
        timeout: Duration,
        max_output_bytes: usize,
    ) -> io::Result<ShellCommandResult>;

    fn run_shell_command_with_options(
        &self,
        cwd: &Path,
        command: &str,
        timeout: Duration,
        max_output_bytes: usize,
        options: &ShellExecOptions,
    ) -> io::Result<ShellCommandResult> {
        let _ = options;
        self.run_shell_command(cwd, command, timeout, max_output_bytes)
    }
}
