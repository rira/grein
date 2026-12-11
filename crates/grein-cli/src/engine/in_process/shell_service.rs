use std::sync::Arc;

use grein_core::model::ThreadId;
use grein_core::port::dto::EngineStreamEvent;
use grein_workspace::port::ShellExecOptions;

use super::super::types::{
    parse_typed_id, EngineError, ShellCommandResult, SHELL_COMMAND_TIMEOUT, SHELL_MAX_OUTPUT_BYTES,
};
use super::EngineRuntime;

pub(super) struct ShellService {
    runtime: Arc<EngineRuntime>,
}

impl ShellService {
    pub(super) fn new(runtime: Arc<EngineRuntime>) -> Self {
        Self { runtime }
    }

    pub(super) async fn run_shell_command(
        &self,
        thread_id: &str,
        command: &str,
    ) -> Result<ShellCommandResult, EngineError> {
        if command.trim().is_empty() {
            return Err(EngineError::InvalidParams(
                "command must not be empty".to_string(),
            ));
        }
        let cwd = parse_typed_id::<ThreadId>(thread_id)
            .as_ref()
            .and_then(|tid| self.runtime.storage.get_thread(tid).ok().flatten())
            .map(|t| self.runtime.resolve_thread_cwd(&t))
            .unwrap_or_else(|| self.runtime.cwd.clone());
        let options = if let Some(prefs) = self.runtime.prefs.as_ref() {
            ShellExecOptions {
                interactive: prefs.bang_interactive_shell().unwrap_or(false),
                rc_file: prefs
                    .bang_shell_rc()
                    .ok()
                    .flatten()
                    .map(std::path::PathBuf::from),
            }
        } else {
            ShellExecOptions::default()
        };
        let cmd = command.to_string();
        let shell = Arc::clone(&self.runtime.shell);
        let mut result = tokio::task::spawn_blocking(move || {
            shell.run_shell_command_with_options(
                &cwd,
                &cmd,
                SHELL_COMMAND_TIMEOUT,
                SHELL_MAX_OUTPUT_BYTES,
                &options,
            )
        })
        .await
        .map_err(|e| EngineError::Transport(format!("shell task panicked: {e}")))?
        .map_err(|e| EngineError::Transport(format!("shell execution failed: {e}")))?;

        if result.timed_out {
            let notice = format!(
                "[command timed out after {}s]",
                SHELL_COMMAND_TIMEOUT.as_secs()
            );
            let trimmed_stderr = result.stderr.trim_end_matches(['\r', '\n']);
            if trimmed_stderr.trim().is_empty() {
                result.stderr = notice;
            } else {
                result.stderr = format!("{trimmed_stderr}\n{notice}");
            }
        }

        self.runtime.emit_tui(EngineStreamEvent::ShellOutput {
            thread_id: thread_id.to_string(),
            command: result.command.clone(),
            stdout: result.stdout.clone(),
            stderr: result.stderr.clone(),
            exit_code: result.exit_code,
        });
        self.runtime.spawn_background_metadata_refresh();
        Ok(result)
    }
}
