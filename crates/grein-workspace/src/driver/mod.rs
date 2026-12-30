pub mod git;
pub mod pty;
pub mod shadow;
pub mod shell;

pub use git::{EnvLookup, GitCliInspector, GitWorktreeDriver, WorktreesBaseResolver};
pub use pty::UnixPtySpawner;
pub use shadow::ShadowCopyIsolator;
pub use shell::PtyShellExecutor;

#[cfg(test)]
mod tests_shadow_containment;
