mod capture;
mod dialect;
mod exec;
#[path = "../shell_vt.rs"]
mod shell_vt;

pub use exec::{
    run_shell_command_blocking, run_shell_command_with_options_blocking,
    run_shell_command_with_pty_and_options_blocking, run_shell_command_with_pty_and_shell_blocking,
    run_shell_command_with_pty_blocking, ShellCommandOutput, ShellExecOptions,
};
pub(crate) use exec::{
    run_shell_command_with_pty_and_env_blocking, ShellExecEnv,
};

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_env_and_pty;
