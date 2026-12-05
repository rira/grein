pub mod podman;
pub mod port;

pub use podman::{sanitize_pod_name, PodmanCliRuntime, SystemContainerCommandRunner};
pub use port::{
    ContainerCommandOutput, ContainerCommandRunner, ContainerError, ContainerExecSpec,
    ContainerMount, ContainerRunSpec, ContainerRuntimePort, ContainerRuntimeStatus, PodInfo,
    PodSpec,
};

pub fn format_mount_arg(mount: &ContainerMount) -> String {
    let mode = if mount.read_only { "ro" } else { "rw" };
    format!("{}:{}:{}", mount.source.display(), mount.target, mode)
}
