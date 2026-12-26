pub mod podman;
pub mod port;
pub mod runner;
pub mod validate;

pub use podman::PodmanCliRuntime;
pub use port::{
    ContainerCommandOutput, ContainerCommandRunner, ContainerError, ContainerExecSpec,
    ContainerMount, ContainerRunSpec, ContainerRuntimePort, ContainerRuntimeStatus, PodInfo,
    PodSpec,
};
pub use runner::SystemContainerCommandRunner;
pub use validate::sanitize_pod_name;

pub fn format_mount_arg(mount: &ContainerMount) -> String {
    let mode = if mount.read_only { "ro" } else { "rw" };
    format!("{}:{}:{}", mount.source.display(), mount.target, mode)
}

#[cfg(test)]
mod tests_hardening;
