use std::fmt;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;

use serde_json::Value;

use super::format_mount_arg;
use super::port::{
    ContainerCommandOutput, ContainerCommandRunner, ContainerError, ContainerExecSpec,
    ContainerMount, ContainerRunSpec, ContainerRuntimePort, ContainerRuntimeStatus, PodInfo,
    PodSpec,
};
pub use super::runner::SystemContainerCommandRunner;
pub use super::validate::sanitize_pod_name;
use super::validate::{
    format_redacted_command, validate_env_pair, validate_extra_args, validate_label_pair,
    validate_mounts, validate_network, validate_non_flag_token, validate_resource_name,
    validate_workdir,
};

enum PodOwnership {
    Missing,
    Managed,
    Unmanaged,
}

const PODMAN_RUNTIME_NAME: &str = "podman";
const MANAGED_LABEL_KEY: &str = "grein.managed";
const MANAGED_LABEL_VALUE: &str = "true";

#[derive(Clone)]
pub struct PodmanCliRuntime {
    program: String,
    runner: Arc<dyn ContainerCommandRunner>,
}

impl fmt::Debug for PodmanCliRuntime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PodmanCliRuntime")
            .field("program", &self.program)
            .finish_non_exhaustive()
    }
}

impl Default for PodmanCliRuntime {
    fn default() -> Self {
        Self::new()
    }
}

impl PodmanCliRuntime {
    pub fn new() -> Self {
        Self {
            program: PODMAN_RUNTIME_NAME.to_string(),
            runner: Arc::new(SystemContainerCommandRunner::new()),
        }
    }

    pub fn with_runner(
        program: impl Into<String>,
        runner: Arc<dyn ContainerCommandRunner>,
    ) -> Self {
        Self {
            program: program.into(),
            runner,
        }
    }

    fn run_checked_with_env(
        &self,
        args: &[String],
        env: &[(String, String)],
    ) -> Result<ContainerCommandOutput, ContainerError> {
        let out = self.runner.run_with_env(&self.program, args, env)?;
        if out.status_code == 0 {
            return Ok(out);
        }
        Err(ContainerError::CommandFailed {
            command: format_redacted_command(&self.program, args),
            code: out.status_code,
            stderr: out.stderr.trim().to_string(),
        })
    }

    fn run_checked(&self, args: &[String]) -> Result<ContainerCommandOutput, ContainerError> {
        self.run_checked_with_env(args, &[])
    }

    fn inspect_pod_ownership(&self, pod_name: &str) -> Result<PodOwnership, ContainerError> {
        let args = vec![
            "pod".to_string(),
            "inspect".to_string(),
            pod_name.to_string(),
        ];
        let out = self.runner.run(&self.program, &args)?;
        if out.status_code != 0 {
            let err_lower = out.stderr.to_ascii_lowercase();
            if err_lower.contains("no such pod") || err_lower.contains("no pod with name or id") {
                return Ok(PodOwnership::Missing);
            }
            return Err(ContainerError::CommandFailed {
                command: format_redacted_command(&self.program, &args),
                code: out.status_code,
                stderr: out.stderr.trim().to_string(),
            });
        }
        let parsed: Value = serde_json::from_str(out.stdout.trim()).map_err(|err| {
            ContainerError::Io(format!("failed to parse podman pod inspect json: {err}"))
        })?;
        let obj = match &parsed {
            Value::Object(map) => Some(map),
            Value::Array(items) => items.first().and_then(Value::as_object),
            _ => None,
        };
        let Some(obj) = obj else {
            return Ok(PodOwnership::Unmanaged);
        };
        let labels = obj
            .get("Labels")
            .and_then(Value::as_object)
            .or_else(|| obj.get("labels").and_then(Value::as_object))
            .or_else(|| {
                obj.get("Config")
                    .and_then(|c| c.get("Labels"))
                    .and_then(Value::as_object)
            });
        let is_managed = labels
            .and_then(|m| m.get(MANAGED_LABEL_KEY))
            .and_then(Value::as_str)
            == Some(MANAGED_LABEL_VALUE);
        Ok(if is_managed {
            PodOwnership::Managed
        } else {
            PodOwnership::Unmanaged
        })
    }

    fn ensure_managed_pod_label(&self, pod_name: &str, action: &str) -> Result<(), ContainerError> {
        match self.inspect_pod_ownership(pod_name)? {
            PodOwnership::Managed => Ok(()),
            PodOwnership::Unmanaged | PodOwnership::Missing => Err(ContainerError::InvalidSpec(
                format!(
                    "refusing to {action} unmanaged pod `{pod_name}` missing label `{MANAGED_LABEL_KEY}={MANAGED_LABEL_VALUE}`"
                ),
            )),
        }
    }

    fn build_run_args(
        &self,
        spec: &ContainerRunSpec,
        detach: bool,
        interactive: bool,
        env_file: Option<&str>,
    ) -> Result<Vec<String>, ContainerError> {
        let image = validate_non_flag_token(&spec.image, "container image")?;
        if let Some(pod) = spec.pod_name.as_deref() {
            validate_resource_name(pod, "pod name")?;
        }
        if let Some(name) = spec.container_name.as_deref() {
            validate_resource_name(name, "container name")?;
        }
        if let Some(net) = spec.network.as_deref().filter(|s| !s.is_empty()) {
            validate_network(net, "network")?;
        }
        if let Some(wd) = spec.workdir.as_deref() {
            validate_workdir(wd)?;
        }
        let canonical_sources = validate_mounts(&spec.mounts)?;
        for (k, v) in &spec.env {
            validate_env_pair(k, v)?;
        }
        validate_extra_args(&spec.extra_args)?;

        let mut args = vec!["run".to_string()];
        if detach {
            args.push("-d".to_string());
        } else if interactive {
            args.push("-i".to_string());
        }
        args.push("--rm".to_string());
        args.push("--security-opt=no-new-privileges:true".to_string());

        if let Some(pod) = &spec.pod_name {
            args.push("--pod".to_string());
            args.push(pod.clone());
        }
        if let Some(name) = &spec.container_name {
            args.push("--name".to_string());
            args.push(name.clone());
        }
        if spec.cap_drop_all {
            args.push("--cap-drop=ALL".to_string());
        }
        if spec.read_only_root {
            args.push("--read-only".to_string());
        }
        if spec.pod_name.is_none() {
            if let Some(net) = spec.network.as_deref().filter(|s| !s.is_empty()) {
                args.push("--network".to_string());
                args.push(net.to_string());
            }
        }
        if let Some(wd) = &spec.workdir {
            args.push("-w".to_string());
            args.push(wd.clone());
        }
        for (mount, canonical_source) in spec.mounts.iter().zip(canonical_sources) {
            args.push("-v".to_string());
            let canonical_mount = ContainerMount {
                source: PathBuf::from(canonical_source),
                target: mount.target.clone(),
                read_only: mount.read_only,
            };
            args.push(format_mount_arg(&canonical_mount));
        }
        if let Some(path) = env_file {
            args.push("--env-file".to_string());
            args.push(path.to_string());
        } else {
            for (k, _) in &spec.env {
                args.push("-e".to_string());
                args.push(k.clone());
            }
        }
        args.extend(spec.extra_args.iter().cloned());
        args.push(image.to_string());
        args.extend(spec.command.iter().cloned());
        Ok(args)
    }
}

fn write_private_env_file(
    env: &[(String, String)],
) -> Result<tempfile::NamedTempFile, ContainerError> {
    for (k, v) in env {
        validate_env_pair(k, v)?;
        if v.contains(['\n', '\r']) {
            return Err(ContainerError::InvalidSpec(format!(
                "environment variable `{k}` value contains newline"
            )));
        }
    }
    let mut builder = tempfile::Builder::new();
    builder.prefix("grein-podman-env-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o600));
    }
    let mut file = builder
        .tempfile()
        .map_err(|err| ContainerError::Io(format!("failed to create sidecar env file: {err}")))?;
    for (k, v) in env {
        writeln!(file, "{k}={v}").map_err(|err| {
            ContainerError::Io(format!("failed to write sidecar env file: {err}"))
        })?;
    }
    file.flush()
        .map_err(|err| ContainerError::Io(format!("failed to flush sidecar env file: {err}")))?;
    Ok(file)
}

fn json_string_field(obj: &serde_json::Map<String, Value>, keys: &[&str]) -> String {
    for key in keys {
        if let Some(val) = obj.get(*key) {
            if let Some(s) = val.as_str() {
                return s.to_string();
            }
            if let Some(arr) = val.as_array() {
                if let Some(first) = arr.first().and_then(Value::as_str) {
                    return first.to_string();
                }
            }
        }
    }
    String::new()
}

impl ContainerRuntimePort for PodmanCliRuntime {
    fn runtime_name(&self) -> &str {
        PODMAN_RUNTIME_NAME
    }

    fn check_availability(&self) -> ContainerRuntimeStatus {
        let args = vec!["--version".to_string()];
        match self.runner.run(&self.program, &args) {
            Ok(out) if out.status_code == 0 => {
                let version = out
                    .stdout
                    .lines()
                    .next()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                let detail = version
                    .clone()
                    .unwrap_or_else(|| "podman available".to_string());
                ContainerRuntimeStatus {
                    available: true,
                    runtime_name: PODMAN_RUNTIME_NAME.to_string(),
                    version,
                    detail,
                }
            }
            Ok(out) => {
                let detail = [out.stderr.trim(), out.stdout.trim()]
                    .into_iter()
                    .find(|s| !s.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| {
                        format!(
                            "{} --version exited with code {}",
                            self.program, out.status_code
                        )
                    });
                ContainerRuntimeStatus {
                    available: false,
                    runtime_name: PODMAN_RUNTIME_NAME.to_string(),
                    version: None,
                    detail,
                }
            }
            Err(err) => ContainerRuntimeStatus {
                available: false,
                runtime_name: PODMAN_RUNTIME_NAME.to_string(),
                version: None,
                detail: err.to_string(),
            },
        }
    }

    fn ensure_pod(&self, spec: &PodSpec) -> Result<String, ContainerError> {
        let pod_name = validate_resource_name(&spec.name, "pod name")?;
        if !spec.network.is_empty() {
            validate_network(&spec.network, "pod network")?;
        }
        for (k, v) in &spec.labels {
            validate_label_pair(k, v)?;
        }

        let exists_args = vec![
            "pod".to_string(),
            "exists".to_string(),
            pod_name.to_string(),
        ];
        let exists_out = self.runner.run(&self.program, &exists_args)?;
        if exists_out.status_code == 0 {
            self.ensure_managed_pod_label(pod_name, "reuse")?;
            return Ok(pod_name.to_string());
        }
        if exists_out.status_code != 1 {
            return Err(ContainerError::CommandFailed {
                command: format_redacted_command(&self.program, &exists_args),
                code: exists_out.status_code,
                stderr: exists_out.stderr.trim().to_string(),
            });
        }

        let mut create_args = vec![
            "pod".to_string(),
            "create".to_string(),
            "--name".to_string(),
            pod_name.to_string(),
        ];
        if !spec.network.is_empty() {
            create_args.push("--network".to_string());
            create_args.push(spec.network.clone());
        }
        create_args.push("--label".to_string());
        create_args.push(format!("{MANAGED_LABEL_KEY}={MANAGED_LABEL_VALUE}"));
        for (k, v) in &spec.labels {
            if k == MANAGED_LABEL_KEY {
                continue;
            }
            create_args.push("--label".to_string());
            create_args.push(format!("{k}={v}"));
        }

        let create_out = self.runner.run(&self.program, &create_args)?;
        if create_out.status_code == 0 {
            return Ok(pod_name.to_string());
        }
        let err_lower = create_out.stderr.to_ascii_lowercase();
        if err_lower.contains("already exists") || err_lower.contains("is in use") {
            self.ensure_managed_pod_label(pod_name, "reuse")?;
            return Ok(pod_name.to_string());
        }
        Err(ContainerError::CommandFailed {
            command: format_redacted_command(&self.program, &create_args),
            code: create_out.status_code,
            stderr: create_out.stderr.trim().to_string(),
        })
    }

    fn start_sidecar(&self, spec: &ContainerRunSpec) -> Result<String, ContainerError> {
        let env_file = if spec.env.is_empty() {
            None
        } else {
            Some(write_private_env_file(&spec.env)?)
        };
        let env_file_path = match env_file.as_ref() {
            Some(file) => Some(file.path().to_str().ok_or_else(|| {
                ContainerError::Io("sidecar env file path is not valid UTF-8".to_string())
            })?),
            None => None,
        };
        let args = self.build_run_args(spec, true, false, env_file_path)?;
        let out = self.run_checked_with_env(&args, &[])?;
        drop(env_file);
        Ok(out.stdout.trim().to_string())
    }

    fn build_stdio_command(
        &self,
        spec: &ContainerRunSpec,
    ) -> Result<(String, Vec<String>), ContainerError> {
        let args = self.build_run_args(spec, false, true, None)?;
        Ok((self.program.clone(), args))
    }

    fn build_exec_command(
        &self,
        spec: &ContainerExecSpec,
    ) -> Result<(String, Vec<String>), ContainerError> {
        let container_name = validate_resource_name(&spec.container_name, "container name")?;
        if spec.command.is_empty() || spec.command[0].trim().is_empty() {
            return Err(ContainerError::InvalidSpec(
                "exec command must not be empty".to_string(),
            ));
        }
        if let Some(wd) = spec.workdir.as_deref() {
            validate_workdir(wd)?;
        }
        for (k, v) in &spec.env {
            validate_env_pair(k, v)?;
        }

        let mut args = vec![
            "exec".to_string(),
            if spec.tty { "-it" } else { "-i" }.to_string(),
        ];
        if let Some(wd) = &spec.workdir {
            args.push("-w".to_string());
            args.push(wd.clone());
        }
        for (k, _) in &spec.env {
            args.push("-e".to_string());
            args.push(k.clone());
        }
        args.push(container_name.to_string());
        args.extend(spec.command.iter().cloned());
        Ok((self.program.clone(), args))
    }

    fn remove_pod(&self, pod_name: &str, force: bool) -> Result<(), ContainerError> {
        let pod_name = validate_resource_name(pod_name, "pod name")?;
        match self.inspect_pod_ownership(pod_name)? {
            PodOwnership::Missing => return Ok(()),
            PodOwnership::Unmanaged => {
                return Err(ContainerError::InvalidSpec(format!(
                    "refusing to remove unmanaged pod `{pod_name}` missing label `{MANAGED_LABEL_KEY}={MANAGED_LABEL_VALUE}`"
                )));
            }
            PodOwnership::Managed => {}
        }
        let mut args = vec!["pod".to_string(), "rm".to_string()];
        if force {
            args.push("-f".to_string());
        }
        args.push(pod_name.to_string());

        let out = self.runner.run(&self.program, &args)?;
        if out.status_code == 0 {
            return Ok(());
        }
        let err_lower = out.stderr.to_ascii_lowercase();
        if err_lower.contains("no such pod") || err_lower.contains("no pod with name or id") {
            return Ok(());
        }
        Err(ContainerError::CommandFailed {
            command: format_redacted_command(&self.program, &args),
            code: out.status_code,
            stderr: out.stderr.trim().to_string(),
        })
    }

    fn list_managed_pods(&self) -> Result<Vec<PodInfo>, ContainerError> {
        let args = vec![
            "pod".to_string(),
            "ps".to_string(),
            "--filter".to_string(),
            format!("label={MANAGED_LABEL_KEY}={MANAGED_LABEL_VALUE}"),
            "--format".to_string(),
            "json".to_string(),
        ];
        let out = self.run_checked(&args)?;
        let trimmed = out.stdout.trim();
        if trimmed.is_empty() || trimmed == "null" || trimmed == "[]" {
            return Ok(Vec::new());
        }

        let parsed: Value = serde_json::from_str(trimmed).map_err(|err| {
            ContainerError::Io(format!("failed to parse podman pod ps json: {err}"))
        })?;
        let Value::Array(items) = parsed else {
            return Err(ContainerError::Io(
                "unexpected podman pod ps json: expected array".to_string(),
            ));
        };

        let mut pods = Vec::with_capacity(items.len());
        for item in items {
            let Value::Object(obj) = item else {
                continue;
            };
            pods.push(PodInfo {
                name: json_string_field(&obj, &["Name", "name", "Names", "names"]),
                id: json_string_field(&obj, &["Id", "id"]),
                status: json_string_field(&obj, &["Status", "status"]),
            });
        }
        Ok(pods)
    }
}
