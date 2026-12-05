use std::fmt;
use std::io::{self, Read};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::Value;

use super::format_mount_arg;
use super::port::{
    ContainerCommandOutput, ContainerCommandRunner, ContainerError, ContainerExecSpec,
    ContainerMount, ContainerRunSpec, ContainerRuntimePort, ContainerRuntimeStatus, PodInfo,
    PodSpec,
};

const DEFAULT_COMMAND_TIMEOUT: Duration = Duration::from_secs(15);
const POLL_INTERVAL: Duration = Duration::from_millis(10);
const PODMAN_RUNTIME_NAME: &str = "podman";
const MANAGED_LABEL_KEY: &str = "grein.managed";
const MANAGED_LABEL_VALUE: &str = "true";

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

fn spawn_pipe_reader<R: Read + Send + 'static>(pipe: Option<R>) -> JoinHandle<String> {
    thread::spawn(move || {
        let Some(mut reader) = pipe else {
            return String::new();
        };
        let mut buf = Vec::new();
        let _ = reader.read_to_end(&mut buf);
        String::from_utf8_lossy(&buf).into_owned()
    })
}

impl ContainerCommandRunner for SystemContainerCommandRunner {
    fn run(&self, program: &str, args: &[String]) -> Result<ContainerCommandOutput, ContainerError> {
        if program.trim().is_empty() {
            return Err(ContainerError::InvalidSpec(
                "container program must not be empty".to_string(),
            ));
        }

        let mut child = Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|err| {
                if err.kind() == io::ErrorKind::NotFound {
                    ContainerError::RuntimeUnavailable(format!(
                        "container runtime `{program}` not found: {err}"
                    ))
                } else {
                    ContainerError::Io(format!("failed to spawn `{program}`: {err}"))
                }
            })?;

        let stdout_handle = spawn_pipe_reader(child.stdout.take());
        let stderr_handle = spawn_pipe_reader(child.stderr.take());
        let deadline = Instant::now() + self.timeout;

        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => {
                    let now = Instant::now();
                    if now >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        let _ = stdout_handle.join();
                        let _ = stderr_handle.join();
                        return Err(ContainerError::Io(format!(
                            "command `{program}` timed out after {:?}",
                            self.timeout
                        )));
                    }
                    let remaining = deadline.saturating_duration_since(now);
                    thread::sleep(remaining.min(POLL_INTERVAL));
                }
                Err(err) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = stdout_handle.join();
                    let _ = stderr_handle.join();
                    return Err(ContainerError::Io(format!(
                        "failed waiting for `{program}`: {err}"
                    )));
                }
            }
        };

        let stdout = stdout_handle.join().unwrap_or_default();
        let stderr = stderr_handle.join().unwrap_or_default();

        Ok(ContainerCommandOutput {
            status_code: status.code().unwrap_or(-1),
            stdout,
            stderr,
        })
    }
}

fn sanitize_slug_part(raw: &str, max_len: usize, fallback: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(max_len));
    let mut prev_dash = true;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash {
            out.push('-');
            prev_dash = true;
        }
        if out.len() >= max_len {
            break;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        fallback.to_string()
    } else {
        out
    }
}

pub fn sanitize_pod_name(profile: &str, scope_id: &str) -> String {
    let slug = sanitize_slug_part(profile, 24, "default");
    let short_id = sanitize_slug_part(scope_id, 16, "0");
    format!("grein-pod-{slug}-{short_id}")
}

fn validate_resource_name<'a>(name: &'a str, kind: &str) -> Result<&'a str, ContainerError> {
    if name.is_empty() {
        return Err(ContainerError::InvalidSpec(format!(
            "{kind} must not be empty"
        )));
    }
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return Err(ContainerError::InvalidSpec(format!(
            "{kind} must not be empty"
        )));
    };
    if !first.is_ascii_alphanumeric() {
        return Err(ContainerError::InvalidSpec(format!(
            "{kind} `{name}` must start with an ASCII alphanumeric character"
        )));
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-')) {
        return Err(ContainerError::InvalidSpec(format!(
            "{kind} `{name}` contains invalid characters"
        )));
    }
    Ok(name)
}

fn validate_non_flag_token<'a>(value: &'a str, kind: &str) -> Result<&'a str, ContainerError> {
    if value.trim().is_empty() {
        return Err(ContainerError::InvalidSpec(format!(
            "{kind} must not be empty"
        )));
    }
    if value.starts_with('-') {
        return Err(ContainerError::InvalidSpec(format!(
            "{kind} `{value}` must not start with `-`"
        )));
    }
    if value.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(ContainerError::InvalidSpec(format!(
            "{kind} `{value}` must not contain whitespace or control characters"
        )));
    }
    Ok(value)
}

fn validate_workdir(workdir: &str) -> Result<(), ContainerError> {
    if workdir.trim().is_empty() {
        return Err(ContainerError::InvalidSpec(
            "workdir must not be empty".to_string(),
        ));
    }
    if workdir.starts_with('-') {
        return Err(ContainerError::InvalidSpec(format!(
            "workdir `{workdir}` must not start with `-`"
        )));
    }
    if workdir.contains(['\0', '\n', '\r']) {
        return Err(ContainerError::InvalidSpec(
            "workdir contains control characters".to_string(),
        ));
    }
    Ok(())
}

fn validate_mount(mount: &ContainerMount) -> Result<(), ContainerError> {
    if mount.source.as_os_str().is_empty() {
        return Err(ContainerError::InvalidSpec(
            "mount source must not be empty".to_string(),
        ));
    }
    let source_str = mount.source.to_string_lossy();
    if source_str.contains([':', '\0', '\n', '\r']) {
        return Err(ContainerError::InvalidSpec(format!(
            "mount source `{source_str}` contains invalid delimiter or control character"
        )));
    }
    if mount.target.trim().is_empty() || !mount.target.starts_with('/') {
        return Err(ContainerError::InvalidSpec(format!(
            "mount target `{}` must be an absolute path",
            mount.target
        )));
    }
    if mount.target.contains([':', '\0', '\n', '\r']) {
        return Err(ContainerError::InvalidSpec(format!(
            "mount target `{}` contains invalid delimiter or control character",
            mount.target
        )));
    }
    Ok(())
}

fn validate_env_pair(key: &str, value: &str) -> Result<(), ContainerError> {
    if key.trim().is_empty() || key.contains(['=', '\0', '\n', '\r']) {
        return Err(ContainerError::InvalidSpec(format!(
            "invalid environment variable key `{key}`"
        )));
    }
    if value.contains('\0') {
        return Err(ContainerError::InvalidSpec(format!(
            "environment variable `{key}` value contains NUL byte"
        )));
    }
    Ok(())
}

fn validate_label_pair(key: &str, value: &str) -> Result<(), ContainerError> {
    if key.trim().is_empty()
        || key.contains('=')
        || key.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(ContainerError::InvalidSpec(format!(
            "invalid label key `{key}`"
        )));
    }
    if value.contains(['\0', '\n', '\r']) {
        return Err(ContainerError::InvalidSpec(format!(
            "label `{key}` value contains control characters"
        )));
    }
    Ok(())
}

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

    fn run_checked(
        &self,
        args: &[String],
    ) -> Result<ContainerCommandOutput, ContainerError> {
        let out = self.runner.run(&self.program, args)?;
        if out.status_code == 0 {
            return Ok(out);
        }
        Err(ContainerError::CommandFailed {
            command: format!("{} {}", self.program, args.join(" ")),
            code: out.status_code,
            stderr: out.stderr.trim().to_string(),
        })
    }

    fn build_run_args(
        &self,
        spec: &ContainerRunSpec,
        detach: bool,
        interactive: bool,
    ) -> Result<Vec<String>, ContainerError> {
        let image = validate_non_flag_token(&spec.image, "container image")?;
        if let Some(pod) = spec.pod_name.as_deref() {
            validate_resource_name(pod, "pod name")?;
        }
        if let Some(name) = spec.container_name.as_deref() {
            validate_resource_name(name, "container name")?;
        }
        if let Some(net) = spec.network.as_deref().filter(|s| !s.is_empty()) {
            validate_non_flag_token(net, "network")?;
        }
        if let Some(wd) = spec.workdir.as_deref() {
            validate_workdir(wd)?;
        }
        for mount in &spec.mounts {
            validate_mount(mount)?;
        }
        for (k, v) in &spec.env {
            validate_env_pair(k, v)?;
        }
        for arg in &spec.extra_args {
            if arg.contains('\0') {
                return Err(ContainerError::InvalidSpec(
                    "extra_args contains NUL byte".to_string(),
                ));
            }
        }

        let mut args = vec!["run".to_string()];
        if detach {
            args.push("-d".to_string());
        } else if interactive {
            args.push("-i".to_string());
        }
        args.push("--rm".to_string());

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
        for mount in &spec.mounts {
            args.push("-v".to_string());
            args.push(format_mount_arg(mount));
        }
        for (k, v) in &spec.env {
            args.push("-e".to_string());
            args.push(format!("{k}={v}"));
        }
        args.extend(spec.extra_args.iter().cloned());
        args.push(image.to_string());
        args.extend(spec.command.iter().cloned());
        Ok(args)
    }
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
                        format!("{} --version exited with code {}", self.program, out.status_code)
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
            validate_non_flag_token(&spec.network, "pod network")?;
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
            return Ok(pod_name.to_string());
        }
        if exists_out.status_code != 1 && !exists_out.stderr.trim().is_empty() {
            return Err(ContainerError::CommandFailed {
                command: format!("{} {}", self.program, exists_args.join(" ")),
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

        let create_out = self.run_checked(&create_args)?;
        let created = create_out.stdout.trim();
        if created.is_empty() {
            Ok(pod_name.to_string())
        } else {
            Ok(created.to_string())
        }
    }

    fn start_sidecar(&self, spec: &ContainerRunSpec) -> Result<String, ContainerError> {
        let args = self.build_run_args(spec, true, false)?;
        let out = self.run_checked(&args)?;
        Ok(out.stdout.trim().to_string())
    }

    fn build_stdio_command(
        &self,
        spec: &ContainerRunSpec,
    ) -> Result<(String, Vec<String>), ContainerError> {
        let args = self.build_run_args(spec, false, true)?;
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
        for (k, v) in &spec.env {
            args.push("-e".to_string());
            args.push(format!("{k}={v}"));
        }
        args.push(container_name.to_string());
        args.extend(spec.command.iter().cloned());
        Ok((self.program.clone(), args))
    }

    fn remove_pod(&self, pod_name: &str, force: bool) -> Result<(), ContainerError> {
        let pod_name = validate_resource_name(pod_name, "pod name")?;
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
            command: format!("{} {}", self.program, args.join(" ")),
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
