use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContainerCommandOutput {
    pub status_code: i32,
    pub stdout: String,
    pub stderr: String,
}

#[derive(Debug, thiserror::Error, Clone, PartialEq, Eq)]
pub enum ContainerError {
    #[error("invalid container specification: {0}")]
    InvalidSpec(String),
    #[error("container runtime unavailable: {0}")]
    RuntimeUnavailable(String),
    #[error("container command `{command}` failed with exit code {code}: {stderr}")]
    CommandFailed {
        command: String,
        code: i32,
        stderr: String,
    },
    #[error("container I/O error: {0}")]
    Io(String),
}

pub trait ContainerCommandRunner: Send + Sync {
    fn run(&self, program: &str, args: &[String])
        -> Result<ContainerCommandOutput, ContainerError>;

    fn run_with_env(
        &self,
        program: &str,
        args: &[String],
        env: &[(String, String)],
    ) -> Result<ContainerCommandOutput, ContainerError> {
        let _ = env;
        self.run(program, args)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ContainerMount {
    pub source: PathBuf,
    pub target: String,
    pub read_only: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PodSpec {
    pub name: String,
    pub network: String,
    pub labels: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ContainerRunSpec {
    pub pod_name: Option<String>,
    pub container_name: Option<String>,
    pub image: String,
    pub mounts: Vec<ContainerMount>,
    pub env: Vec<(String, String)>,
    pub workdir: Option<String>,
    pub network: Option<String>,
    pub read_only_root: bool,
    pub cap_drop_all: bool,
    pub command: Vec<String>,
    pub extra_args: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ContainerExecSpec {
    pub container_name: String,
    pub workdir: Option<String>,
    pub env: Vec<(String, String)>,
    pub tty: bool,
    pub command: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PodInfo {
    pub name: String,
    pub id: String,
    pub status: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ContainerRuntimeStatus {
    pub available: bool,
    pub runtime_name: String,
    pub version: Option<String>,
    pub detail: String,
}

pub trait ContainerRuntimePort: Send + Sync {
    fn runtime_name(&self) -> &str;
    fn check_availability(&self) -> ContainerRuntimeStatus;
    fn ensure_pod(&self, spec: &PodSpec) -> Result<String, ContainerError>;
    fn start_sidecar(&self, spec: &ContainerRunSpec) -> Result<String, ContainerError>;
    fn build_stdio_command(
        &self,
        spec: &ContainerRunSpec,
    ) -> Result<(String, Vec<String>), ContainerError>;
    fn build_exec_command(
        &self,
        spec: &ContainerExecSpec,
    ) -> Result<(String, Vec<String>), ContainerError>;
    fn remove_pod(&self, pod_name: &str, force: bool) -> Result<(), ContainerError>;
    fn list_managed_pods(&self) -> Result<Vec<PodInfo>, ContainerError>;
}
