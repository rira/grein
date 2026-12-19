pub mod allocator;
pub mod container;
pub mod diff;
pub mod driver;
pub mod environment;
pub mod files;
pub mod git;
pub mod git_status;
pub(crate) mod patch_apply;
pub mod port;
pub(crate) mod process_runner;
pub mod pty_session;
pub mod routing;
pub mod shadow;
pub mod shell;
pub(crate) mod snapshot_git;
pub mod teardown;
pub mod worktrees;

pub use container::{
    sanitize_pod_name, ContainerCommandOutput, ContainerCommandRunner, ContainerError,
    ContainerExecSpec, ContainerMount, ContainerRunSpec, ContainerRuntimePort,
    ContainerRuntimeStatus, PodInfo, PodSpec, PodmanCliRuntime, SystemContainerCommandRunner,
};
pub use driver::{
    GitCliInspector, GitWorktreeDriver, PtyShellExecutor, ShadowCopyIsolator, UnixPtySpawner,
};
pub use files::list_workspace_files;
pub use grein_core::port::dto::{
    PtyCell, PtyColor, PtyMouseEncoding, PtyMouseMode, PtyScreenSnapshot,
};
pub use port::{
    AllocatedWorktree, ApplyOutcome, ApplyPreflightReport, ApplyPreflightStatus,
    CapturedSnapshot, GitInspectorPort, PtySpawnerPort, ShellExecOptions, ShellExecutorPort,
    SnapshotDiffOutput, SnapshotHandle, SnapshotRestoreStats, TerminalPtyHandle,
    WorkspaceIsolationPort, WorkspaceSnapshotPort, WorktreeDeltaStats, WorktreePatchPort,
};
pub use routing::RoutingWorkspaceIsolator;
