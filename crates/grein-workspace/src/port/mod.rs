pub mod isolation;
pub mod pty;
pub mod shell;

pub use isolation::{GitInspectorPort, WorkspaceIsolationPort};
pub use pty::{PtySpawnerPort, TerminalPtyHandle};
pub use shell::{ShellExecOptions, ShellExecutorPort};

// Wave 3A transitional re-exports so downstream crates continue compiling until Wave 3B.
pub use crate::driver::{
    GitCliInspector, GitWorktreeDriver, PtyShellExecutor, ShadowCopyIsolator, UnixPtySpawner,
};
