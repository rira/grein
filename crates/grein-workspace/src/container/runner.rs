use std::io;
use std::process::Command;
use std::time::Duration;

use super::port::{ContainerCommandOutput, ContainerCommandRunner, ContainerError};
use crate::process_runner::{self, ProcessError, ProcessRunOptions};

const DEFAULT_COMMAND_TIMEOUT: Duration = Duration::from_secs(15);
const KILL_REAP_TIMEOUT: Duration = Duration::from_millis(500);
const PIPE_JOIN_TIMEOUT: Duration = Duration::from_millis(100);

#[derive(Debug, Clone, Copy)]
pub struct SystemContainerCommandRunner {
    timeout: Duration,
}

impl Default for SystemContainerCommandRunner {
    fn default() -> Self {
        Self::new()
    }
}

impl SystemContainerCommandRunner {
    pub fn new() -> Self {
        Self {
            timeout: DEFAULT_COMMAND_TIMEOUT,
        }
    }

    pub fn with_timeout(timeout: Duration) -> Self {
        Self { timeout }
    }
}

impl ContainerCommandRunner for SystemContainerCommandRunner {
    fn run(
        &self,
        program: &str,
        args: &[String],
    ) -> Result<ContainerCommandOutput, ContainerError> {
        self.run_with_env(program, args, &[])
    }

    fn run_with_env(
        &self,
        program: &str,
        args: &[String],
        env: &[(String, String)],
    ) -> Result<ContainerCommandOutput, ContainerError> {
        if program.trim().is_empty() {
            return Err(ContainerError::InvalidSpec(
                "container program must not be empty".to_string(),
            ));
        }

        let mut cmd = Command::new(program);
        cmd.args(args);
        cmd.env("LC_ALL", "C");
        for (key, value) in env {
            cmd.env(key, value);
        }

        let options = ProcessRunOptions {
            timeout: Some(self.timeout),
            isolate_process_group: true,
            kill_reap_timeout: KILL_REAP_TIMEOUT,
            timeout_drain_timeout: PIPE_JOIN_TIMEOUT,
            ..ProcessRunOptions::default()
        };

        let output = process_runner::run_command(cmd, &options).map_err(|err| match err {
            ProcessError::Spawn(io_err) if io_err.kind() == io::ErrorKind::NotFound => {
                ContainerError::RuntimeUnavailable(format!(
                    "container runtime `{program}` not found: {io_err}"
                ))
            }
            ProcessError::Spawn(io_err) => {
                ContainerError::Io(format!("failed to spawn `{program}`: {io_err}"))
            }
            ProcessError::Timeout(_) => ContainerError::Io(format!(
                "command `{program}` timed out after {:?}",
                self.timeout
            )),
            ProcessError::Wait(io_err) => {
                ContainerError::Io(format!("failed waiting for `{program}`: {io_err}"))
            }
            other => ContainerError::Io(format!("failed executing `{program}`: {other}")),
        })?;

        Ok(ContainerCommandOutput {
            status_code: output.status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        })
    }
}
