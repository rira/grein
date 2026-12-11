use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use grein_acp::{AcpEnvVar, AcpHttpHeader, AcpMcpServer, AcpSpawnConfig};
use grein_core::profiles::{
    render_mcp_servers_json, McpServerConfig, McpTransport, ProfileConfig, WorkspaceMountMode,
    DEFAULT_PROFILE_NAME,
};
use grein_workspace::{
    sanitize_pod_name, ContainerMount, ContainerRunSpec, ContainerRuntimePort, PodSpec,
    PodmanCliRuntime,
};

pub use crate::engine::{AgentIsolationPort, PreparedSpawn};

fn expand_tilde(raw: &str) -> PathBuf {
    let trimmed = raw.trim();
    if trimmed == "~" {
        if let Some(home) = std::env::var_os("HOME").filter(|h| !h.is_empty()) {
            return PathBuf::from(home);
        }
    } else if let Some(rest) = trimmed.strip_prefix("~/") {
        if let Some(home) = std::env::var_os("HOME").filter(|h| !h.is_empty()) {
            let rel = rest.trim_start_matches('/');
            return if rel.is_empty() {
                PathBuf::from(home)
            } else {
                PathBuf::from(home).join(rel)
            };
        }
    }
    PathBuf::from(trimmed)
}

fn sanitize_path_segment(raw: &str) -> String {
    let mut out: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    while out.ends_with('-') && out.len() > 1 {
        out.pop();
    }
    if out.is_empty() {
        "default".to_string()
    } else {
        out
    }
}

fn sanitize_sidecar_name(pod_name: &str, server_name: &str) -> String {
    let pod_slug = sanitize_path_segment(pod_name).to_ascii_lowercase();
    let srv_slug = sanitize_path_segment(server_name).to_ascii_lowercase();
    let mut combined = format!("{pod_slug}-{srv_slug}");
    if !combined.starts_with(|c: char| c.is_ascii_alphanumeric()) {
        combined = format!("c-{combined}");
    }
    if combined.len() > 63 {
        combined.truncate(63);
    }
    while combined.ends_with(['-', '_']) && combined.len() > 1 {
        combined.pop();
    }
    if combined.is_empty() {
        "c-sidecar".to_string()
    } else {
        combined
    }
}

fn process_host_env() -> BTreeMap<String, String> {
    std::env::vars().collect()
}

fn resolve_server_env(
    server: &McpServerConfig,
    host_env: &BTreeMap<String, String>,
) -> Vec<(String, String)> {
    let mut resolved = BTreeMap::new();
    for key in &server.env_from_host {
        let trimmed = key.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(val) = host_env.get(trimmed) {
            resolved.insert(trimmed.to_string(), val.clone());
        }
    }
    for (key, val) in &server.env {
        resolved.insert(key.clone(), val.clone());
    }
    resolved.into_iter().collect()
}

fn set_spawn_env(spawn: &mut AcpSpawnConfig, key: &str, value: &str) {
    spawn.env.retain(|(k, _)| k != key);
    spawn.env_remove.retain(|k| k != key);
    spawn.env.push((key.to_string(), value.to_string()));
}

fn apply_profile_env(
    spawn: &mut AcpSpawnConfig,
    profile: &ProfileConfig,
    host_env: &BTreeMap<String, String>,
) {
    let remove_keys: BTreeSet<String> = profile
        .env_remove
        .iter()
        .map(|k| k.trim().to_string())
        .filter(|k| !k.is_empty())
        .collect();
    if !remove_keys.is_empty() {
        spawn.env.retain(|(k, _)| !remove_keys.contains(k));
        for key in &remove_keys {
            if !spawn.env_remove.contains(key) {
                spawn.env_remove.push(key.clone());
            }
        }
    }

    for key in &profile.env_from_host {
        let trimmed = key.trim();
        if trimmed.is_empty() || remove_keys.contains(trimmed) {
            continue;
        }
        if let Some(val) = host_env.get(trimmed) {
            set_spawn_env(spawn, trimmed, val);
        }
    }
    for (k, v) in &profile.env {
        set_spawn_env(spawn, k, v);
    }
}

fn write_mcp_json_file(path: &Path, json: &str) -> Result<(), String> {
    use std::io::Write;

    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    grein_core::paths::ensure_private_dir(parent)
        .map_err(|e| format!("failed to prepare private dir {}: {e}", parent.display()))?;

    let mut tmp = tempfile::Builder::new()
        .prefix(".mcp-")
        .suffix(".tmp")
        .tempfile_in(parent)
        .map_err(|e| format!("failed to create temp file in {}: {e}", parent.display()))?;
    tmp.write_all(json.as_bytes())
        .and_then(|_| tmp.as_file().sync_all())
        .map_err(|e| format!("failed to write {}: {e}", tmp.path().display()))?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tmp.as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("failed to chmod {}: {e}", tmp.path().display()))?;
    }

    tmp.persist(path)
        .map_err(|e| format!("failed to persist {}: {}", path.display(), e.error))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("failed to chmod {}: {e}", path.display()))?;
    }
    Ok(())
}

fn remove_mcp_json_and_empty_dir(path: &Path) {
    let _ = std::fs::remove_file(path);
    if let Some(parent) = path.parent() {
        let _ = std::fs::remove_dir(parent);
    }
}

fn container_spec_from_mcp(
    server: &McpServerConfig,
    pod_name: Option<String>,
    container_name: Option<String>,
    env: Vec<(String, String)>,
) -> ContainerRunSpec {
    let mut command = Vec::new();
    if let Some(cmd) = server
        .command
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        command.push(cmd.to_string());
    }
    command.extend(server.args.iter().cloned());

    let mounts = server
        .mounts
        .iter()
        .map(|m| ContainerMount {
            source: expand_tilde(&m.source),
            target: m.target.clone(),
            read_only: m.read_only,
        })
        .collect();

    ContainerRunSpec {
        pod_name,
        container_name,
        image: server.image.clone().unwrap_or_default(),
        mounts,
        env,
        workdir: None,
        network: server.network.clone(),
        read_only_root: server.read_only_root,
        cap_drop_all: true,
        command,
        extra_args: Vec::new(),
    }
}

fn convert_mcp_headers(headers: &BTreeMap<String, String>) -> Vec<AcpHttpHeader> {
    headers
        .iter()
        .map(|(name, value)| AcpHttpHeader {
            name: name.clone(),
            value: value.clone(),
        })
        .collect()
}

fn convert_mcp_env(env: Vec<(String, String)>) -> Vec<AcpEnvVar> {
    env.into_iter()
        .map(|(name, value)| AcpEnvVar { name, value })
        .collect()
}

pub struct HostIsolatedConfigProvider {
    container_runtime: Arc<dyn ContainerRuntimePort>,
    mcp_paths: Mutex<HashMap<String, Vec<PathBuf>>>,
}

impl Default for HostIsolatedConfigProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl HostIsolatedConfigProvider {
    pub fn new() -> Self {
        Self {
            container_runtime: Arc::new(PodmanCliRuntime::new()),
            mcp_paths: Mutex::new(HashMap::new()),
        }
    }

    pub fn with_container_runtime(container_runtime: Arc<dyn ContainerRuntimePort>) -> Self {
        Self {
            container_runtime,
            mcp_paths: Mutex::new(HashMap::new()),
        }
    }
}

impl AgentIsolationPort for HostIsolatedConfigProvider {
    fn prepare_spawn(
        &self,
        profile: &ProfileConfig,
        scope_key: &str,
        _workspace_dir: &Path,
        mut base_spawn: AcpSpawnConfig,
        state_dir: &Path,
    ) -> Result<PreparedSpawn, String> {
        let host_env = process_host_env();
        apply_profile_env(&mut base_spawn, profile, &host_env);

        let mut mcp_servers = Vec::with_capacity(profile.mcp_servers.len());
        for server in &profile.mcp_servers {
            let resolved_env = resolve_server_env(server, &host_env);
            match server.transport {
                McpTransport::Stdio => {
                    mcp_servers.push(AcpMcpServer::Stdio {
                        name: server.name.clone(),
                        command: server.command.clone().unwrap_or_default(),
                        args: server.args.clone(),
                        env: convert_mcp_env(resolved_env),
                    });
                }
                McpTransport::Http => {
                    mcp_servers.push(AcpMcpServer::Http {
                        name: server.name.clone(),
                        url: server.url.clone().unwrap_or_default(),
                        headers: convert_mcp_headers(&server.headers),
                    });
                }
                McpTransport::Sse => {
                    mcp_servers.push(AcpMcpServer::Sse {
                        name: server.name.clone(),
                        url: server.url.clone().unwrap_or_default(),
                        headers: convert_mcp_headers(&server.headers),
                    });
                }
                McpTransport::Container => {
                    let mut run_spec = container_spec_from_mcp(server, None, None, Vec::new());
                    for (key, _) in &resolved_env {
                        run_spec.extra_args.push("-e".to_string());
                        run_spec.extra_args.push(key.clone());
                    }
                    let (cmd, args) = self
                        .container_runtime
                        .build_stdio_command(&run_spec)
                        .map_err(|e| e.to_string())?;
                    mcp_servers.push(AcpMcpServer::Stdio {
                        name: server.name.clone(),
                        command: cmd,
                        args,
                        env: convert_mcp_env(resolved_env),
                    });
                }
            }
        }

        if profile.isolation.isolate_host_config || profile.name != DEFAULT_PROFILE_NAME {
            let mcp_json_path = state_dir
                .join("profiles")
                .join(sanitize_path_segment(&profile.name))
                .join(sanitize_path_segment(scope_key))
                .join("mcp.json");
            let rendered = render_mcp_servers_json(&profile.mcp_servers, &host_env);
            write_mcp_json_file(&mcp_json_path, &rendered)?;
            set_spawn_env(&mut base_spawn, "GREIN_PROFILE", &profile.name);
            set_spawn_env(
                &mut base_spawn,
                "GREIN_MCP_CONFIG",
                &mcp_json_path.to_string_lossy(),
            );
            if let Ok(mut paths) = self.mcp_paths.lock() {
                let entry = paths.entry(scope_key.to_string()).or_default();
                if !entry.contains(&mcp_json_path) {
                    entry.push(mcp_json_path);
                }
            }
        }

        Ok(PreparedSpawn {
            spawn_config: base_spawn,
            mcp_servers,
            pod_name: None,
            session_cwd: None,
        })
    }

    fn teardown_scope(&self, scope_key: &str) -> Result<(), String> {
        let paths = self
            .mcp_paths
            .lock()
            .map_err(|_| "host mcp paths lock poisoned".to_string())?
            .remove(scope_key)
            .unwrap_or_default();
        for path in paths {
            remove_mcp_json_and_empty_dir(&path);
        }
        Ok(())
    }
}

#[derive(Debug, Clone)]
struct ManagedPodScope {
    pod_name: String,
    mcp_json_path: Option<PathBuf>,
}

struct PodSpawnRollbackGuard<'a> {
    runtime: &'a dyn ContainerRuntimePort,
    managed_pods: &'a Mutex<HashMap<String, ManagedPodScope>>,
    scope_key: String,
    pod_name: String,
    mcp_json_path: Option<PathBuf>,
    created_by_us: bool,
    armed: bool,
}

impl<'a> PodSpawnRollbackGuard<'a> {
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for PodSpawnRollbackGuard<'_> {
    fn drop(&mut self) {
        if !self.armed || !self.created_by_us {
            return;
        }
        if let Ok(mut pods) = self.managed_pods.lock() {
            pods.remove(&self.scope_key);
        }
        if let Some(ref path) = self.mcp_json_path {
            remove_mcp_json_and_empty_dir(path);
        }
        let _ = self.runtime.remove_pod(&self.pod_name, true);
    }
}

pub struct PodmanPodIsolationProvider {
    runtime: Arc<dyn ContainerRuntimePort>,
    managed_pods: Mutex<HashMap<String, ManagedPodScope>>,
    scope_locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
}

impl Default for PodmanPodIsolationProvider {
    fn default() -> Self {
        Self::new(Arc::new(PodmanCliRuntime::new()))
    }
}

impl PodmanPodIsolationProvider {
    pub fn new(runtime: Arc<dyn ContainerRuntimePort>) -> Self {
        Self {
            runtime,
            managed_pods: Mutex::new(HashMap::new()),
            scope_locks: Mutex::new(HashMap::new()),
        }
    }

    fn scope_lock(&self, scope_key: &str) -> Result<Arc<Mutex<()>>, String> {
        let mut locks = self
            .scope_locks
            .lock()
            .map_err(|_| "podman scope locks poisoned".to_string())?;
        Ok(Arc::clone(
            locks
                .entry(scope_key.to_string())
                .or_insert_with(|| Arc::new(Mutex::new(()))),
        ))
    }

    pub fn pod_name_for_scope(&self, scope_key: &str) -> Option<String> {
        self.managed_pods
            .lock()
            .ok()
            .and_then(|map| map.get(scope_key).map(|s| s.pod_name.clone()))
    }
}

impl AgentIsolationPort for PodmanPodIsolationProvider {
    fn driver_scope_key(&self, _profile: &ProfileConfig, scope_key: &str) -> String {
        format!("pod:{scope_key}")
    }

    fn tracks_pod_scope(&self) -> bool {
        true
    }

    fn prepare_spawn(
        &self,
        profile: &ProfileConfig,
        scope_key: &str,
        workspace_dir: &Path,
        mut base_spawn: AcpSpawnConfig,
        state_dir: &Path,
    ) -> Result<PreparedSpawn, String> {
        let podman = profile.isolation.podman.as_ref().ok_or_else(|| {
            format!(
                "profile '{}' uses podman isolation without [isolation.podman] config",
                profile.name
            )
        })?;
        let pod_name = sanitize_pod_name(&profile.name, scope_key);
        let scope_lock = self.scope_lock(scope_key)?;
        let _scope_guard = scope_lock
            .lock()
            .map_err(|_| "podman scope lock poisoned".to_string())?;

        let already_managed = self
            .managed_pods
            .lock()
            .map_err(|_| "managed pods lock poisoned".to_string())?
            .contains_key(scope_key);
        let existed_in_runtime = self
            .runtime
            .list_managed_pods()
            .ok()
            .is_some_and(|pods| pods.iter().any(|p| p.name == pod_name));
        let created_by_us = !already_managed && !existed_in_runtime;

        let mut labels = BTreeMap::new();
        labels.insert("grein.profile".to_string(), profile.name.clone());
        labels.insert("grein.scope".to_string(), scope_key.to_string());
        self.runtime
            .ensure_pod(&PodSpec {
                name: pod_name.clone(),
                network: podman.network.clone(),
                labels,
            })
            .map_err(|e| e.to_string())?;

        let mcp_json_path = state_dir.join("pods").join(&pod_name).join("mcp.json");
        let mut rollback = PodSpawnRollbackGuard {
            runtime: self.runtime.as_ref(),
            managed_pods: &self.managed_pods,
            scope_key: scope_key.to_string(),
            pod_name: pod_name.clone(),
            mcp_json_path: Some(mcp_json_path.clone()),
            created_by_us,
            armed: true,
        };

        if created_by_us {
            if let Ok(mut pods) = self.managed_pods.lock() {
                pods.insert(
                    scope_key.to_string(),
                    ManagedPodScope {
                        pod_name: pod_name.clone(),
                        mcp_json_path: Some(mcp_json_path.clone()),
                    },
                );
            }
        }

        let host_env = process_host_env();
        let rendered = render_mcp_servers_json(&profile.mcp_servers, &host_env);
        write_mcp_json_file(&mcp_json_path, &rendered)?;

        let mut mcp_servers = Vec::new();
        for server in &profile.mcp_servers {
            let resolved_env = resolve_server_env(server, &host_env);
            match server.transport {
                McpTransport::Stdio => {
                    mcp_servers.push(AcpMcpServer::Stdio {
                        name: server.name.clone(),
                        command: server.command.clone().unwrap_or_default(),
                        args: server.args.clone(),
                        env: convert_mcp_env(resolved_env),
                    });
                }
                McpTransport::Http => {
                    mcp_servers.push(AcpMcpServer::Http {
                        name: server.name.clone(),
                        url: server.url.clone().unwrap_or_default(),
                        headers: convert_mcp_headers(&server.headers),
                    });
                }
                McpTransport::Sse => {
                    mcp_servers.push(AcpMcpServer::Sse {
                        name: server.name.clone(),
                        url: server.url.clone().unwrap_or_default(),
                        headers: convert_mcp_headers(&server.headers),
                    });
                }
                McpTransport::Container => {
                    let sidecar_spec = container_spec_from_mcp(
                        server,
                        Some(pod_name.clone()),
                        Some(sanitize_sidecar_name(&pod_name, &server.name)),
                        resolved_env.clone(),
                    );
                    self.runtime
                        .start_sidecar(&sidecar_spec)
                        .map_err(|e| e.to_string())?;
                    if let Some(url) = server
                        .url
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        mcp_servers.push(AcpMcpServer::Http {
                            name: server.name.clone(),
                            url: url.to_string(),
                            headers: convert_mcp_headers(&server.headers),
                        });
                    } else if let Some(cmd) = server
                        .command
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        mcp_servers.push(AcpMcpServer::Stdio {
                            name: server.name.clone(),
                            command: cmd.to_string(),
                            args: server.args.clone(),
                            env: convert_mcp_env(resolved_env),
                        });
                    }
                }
            }
        }

        let mut mounts = vec![
            ContainerMount {
                source: mcp_json_path,
                target: "/etc/grein/mcp.json".to_string(),
                read_only: true,
            },
            ContainerMount {
                source: workspace_dir.to_path_buf(),
                target: "/workspace".to_string(),
                read_only: podman.workspace_mount == WorkspaceMountMode::ReadOnly,
            },
        ];
        for auth in &podman.auth_mounts {
            mounts.push(ContainerMount {
                source: expand_tilde(&auth.source),
                target: auth.target.clone(),
                read_only: auth.read_only,
            });
        }

        apply_profile_env(&mut base_spawn, profile, &host_env);
        set_spawn_env(&mut base_spawn, "GREIN_PROFILE", &profile.name);
        set_spawn_env(&mut base_spawn, "GREIN_MCP_CONFIG", "/etc/grein/mcp.json");

        let mut container_cmd = Vec::with_capacity(1 + base_spawn.args.len());
        container_cmd.push(base_spawn.command.clone());
        container_cmd.extend(base_spawn.args.iter().cloned());

        let agent_spec = ContainerRunSpec {
            pod_name: Some(pod_name.clone()),
            container_name: None,
            image: podman.image.clone(),
            mounts,
            env: base_spawn.env.clone(),
            workdir: Some("/workspace".to_string()),
            network: Some(podman.network.clone()),
            read_only_root: false,
            cap_drop_all: true,
            command: container_cmd,
            extra_args: podman.extra_args.clone(),
        };

        let (program, args) = self
            .runtime
            .build_stdio_command(&agent_spec)
            .map_err(|e| e.to_string())?;
        base_spawn.command = program;
        base_spawn.args = args;
        base_spawn.cwd = Some(workspace_dir.to_path_buf());
        rollback.disarm();

        Ok(PreparedSpawn {
            spawn_config: base_spawn,
            mcp_servers,
            pod_name: Some(pod_name),
            session_cwd: Some(PathBuf::from("/workspace")),
        })
    }

    fn teardown_scope(&self, scope_key: &str) -> Result<(), String> {
        let scope_lock = self.scope_lock(scope_key)?;
        let _scope_guard = scope_lock
            .lock()
            .map_err(|_| "podman scope lock poisoned".to_string())?;
        let scope = self
            .managed_pods
            .lock()
            .map_err(|_| "managed pods lock poisoned".to_string())?
            .remove(scope_key)
            .or_else(|| {
                scope_key
                    .starts_with("grein-pod-")
                    .then(|| ManagedPodScope {
                        pod_name: scope_key.to_string(),
                        mcp_json_path: None,
                    })
            });
        let Some(scope) = scope else {
            return Ok(());
        };
        if let Some(ref mcp_path) = scope.mcp_json_path {
            remove_mcp_json_and_empty_dir(mcp_path);
        }
        self.runtime
            .remove_pod(&scope.pod_name, true)
            .map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_sidecar_name_lowercases_and_caps_at_63_chars() {
        let name = sanitize_sidecar_name(
            "grein-pod-UpperCase-Very-Long-Profile-Name-1234567890",
            "Sidecar_Server_With_Very_Long_Name_Exceeding_Limit",
        );
        assert!(name.len() <= 63, "len {} > 63: {name}", name.len());
        assert_eq!(name, name.to_ascii_lowercase());
        assert!(name.chars().next().is_some_and(|c| c.is_ascii_alphanumeric()));
    }

    #[test]
    fn podman_rollback_does_not_remove_existing_sibling_pod_on_failure() {
        use grein_core::profiles::{IsolationConfig, PodmanProfileConfig};
        use grein_workspace::{ContainerError, ContainerExecSpec, ContainerRuntimeStatus, PodInfo};
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct SiblingFailRuntime {
            sidecar_calls: AtomicUsize,
            removed: Mutex<Vec<String>>,
        }

        impl ContainerRuntimePort for SiblingFailRuntime {
            fn runtime_name(&self) -> &str {
                "podman-stub"
            }
            fn check_availability(&self) -> ContainerRuntimeStatus {
                unreachable!()
            }
            fn ensure_pod(&self, spec: &PodSpec) -> Result<String, ContainerError> {
                Ok(spec.name.clone())
            }
            fn start_sidecar(&self, spec: &ContainerRunSpec) -> Result<String, ContainerError> {
                let n = self.sidecar_calls.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    Ok(spec
                        .container_name
                        .clone()
                        .unwrap_or_else(|| "sidecar-0".into()))
                } else {
                    Err(ContainerError::CommandFailed {
                        command: "podman run".into(),
                        code: 125,
                        stderr: "second thread sidecar failed".into(),
                    })
                }
            }
            fn build_stdio_command(
                &self,
                spec: &ContainerRunSpec,
            ) -> Result<(String, Vec<String>), ContainerError> {
                Ok(("podman".into(), spec.command.clone()))
            }
            fn build_exec_command(
                &self,
                _spec: &ContainerExecSpec,
            ) -> Result<(String, Vec<String>), ContainerError> {
                unreachable!()
            }
            fn remove_pod(&self, pod_name: &str, _force: bool) -> Result<(), ContainerError> {
                self.removed.lock().unwrap().push(pod_name.to_string());
                Ok(())
            }
            fn list_managed_pods(&self) -> Result<Vec<PodInfo>, ContainerError> {
                Ok(Vec::new())
            }
        }

        let temp = tempfile::tempdir().expect("tempdir");
        let rt = Arc::new(SiblingFailRuntime {
            sidecar_calls: AtomicUsize::new(0),
            removed: Mutex::new(Vec::new()),
        });
        let provider = PodmanPodIsolationProvider::new(Arc::clone(&rt) as Arc<dyn ContainerRuntimePort>);

        let mut prof = ProfileConfig::builtin_default();
        prof.name = "sibling-pod".to_string();
        prof.isolation = IsolationConfig {
            backend: grein_core::profiles::IsolationBackend::Podman,
            isolate_host_config: true,
            podman: Some(PodmanProfileConfig {
                image: "ghcr.io/grein/dev:1".into(),
                network: "none".into(),
                workspace_mount: WorkspaceMountMode::ReadOnly,
                encapsulate_shell: false,
                auth_mounts: Vec::new(),
                extra_args: Vec::new(),
            }),
        };
        prof.mcp_servers.push(McpServerConfig {
            name: "sidecar".into(),
            transport: McpTransport::Container,
            command: None,
            args: Vec::new(),
            url: Some("http://127.0.0.1:8080".into()),
            headers: BTreeMap::new(),
            env: BTreeMap::new(),
            env_from_host: Vec::new(),
            image: Some("ghcr.io/grein/sidecar:1".into()),
            network: Some("none".into()),
            mounts: Vec::new(),
            read_only_root: true,
        });

        let state_dir = temp.path().join("state");
        let prepared1 = provider
            .prepare_spawn(
                &prof,
                "shared-root",
                temp.path(),
                AcpSpawnConfig::new("claude", Vec::<String>::new()),
                &state_dir,
            )
            .expect("first sibling succeeds");
        assert_eq!(
            prepared1.session_cwd.as_deref(),
            Some(Path::new("/workspace"))
        );

        let err = provider
            .prepare_spawn(
                &prof,
                "shared-root",
                temp.path(),
                AcpSpawnConfig::new("claude", Vec::<String>::new()),
                &state_dir,
            )
            .expect_err("second sibling fails");
        assert!(err.contains("second thread sidecar failed"));
        assert!(
            rt.removed.lock().unwrap().is_empty(),
            "second thread rollback must NOT remove sibling thread's live pod"
        );
        assert!(
            provider.pod_name_for_scope("shared-root").is_some(),
            "first sibling pod scope must stay tracked"
        );
    }

    #[test]
    fn host_isolated_teardown_scope_removes_mcp_json_secrets() {
        let temp = tempfile::tempdir().expect("tempdir");
        let provider = HostIsolatedConfigProvider::new();
        let mut prof = ProfileConfig::builtin_default();
        prof.name = "secret-host".to_string();
        prof.isolation.isolate_host_config = true;
        prof.mcp_servers.push(McpServerConfig {
            name: "api".into(),
            transport: McpTransport::Stdio,
            command: Some("mcp-bin".into()),
            args: Vec::new(),
            url: None,
            headers: BTreeMap::new(),
            env: BTreeMap::from([("SECRET_KEY".into(), "top-secret".into())]),
            env_from_host: Vec::new(),
            image: None,
            network: None,
            mounts: Vec::new(),
            read_only_root: false,
        });

        let state_dir = temp.path().join("state");
        provider
            .prepare_spawn(
                &prof,
                "root-host-1",
                temp.path(),
                AcpSpawnConfig::new("claude", Vec::<String>::new()),
                &state_dir,
            )
            .expect("prepare_spawn");
        let mcp_json = state_dir
            .join("profiles")
            .join("secret-host")
            .join("root-host-1")
            .join("mcp.json");
        assert!(mcp_json.exists(), "mcp.json must be created");

        provider
            .teardown_scope("root-host-1")
            .expect("teardown_scope");
        assert!(
            !mcp_json.exists(),
            "teardown_scope must remove mcp.json secrets"
        );
    }

    #[test]
    fn podman_teardown_scope_serializes_with_prepare_spawn_via_scope_lock() {
        use grein_core::profiles::{IsolationConfig, PodmanProfileConfig};
        use grein_workspace::{ContainerError, ContainerExecSpec, ContainerRuntimeStatus, PodInfo};
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::mpsc;

        struct BlockingTeardownRuntime {
            remove_started: Mutex<Option<mpsc::Sender<()>>>,
            allow_remove_finish: Mutex<Option<mpsc::Receiver<()>>>,
            ensure_called: AtomicBool,
        }

        impl ContainerRuntimePort for BlockingTeardownRuntime {
            fn runtime_name(&self) -> &str {
                "podman-stub"
            }
            fn check_availability(&self) -> ContainerRuntimeStatus {
                unreachable!()
            }
            fn ensure_pod(&self, spec: &PodSpec) -> Result<String, ContainerError> {
                self.ensure_called.store(true, Ordering::SeqCst);
                Ok(spec.name.clone())
            }
            fn start_sidecar(&self, spec: &ContainerRunSpec) -> Result<String, ContainerError> {
                Ok(spec.container_name.clone().unwrap_or_default())
            }
            fn build_stdio_command(
                &self,
                spec: &ContainerRunSpec,
            ) -> Result<(String, Vec<String>), ContainerError> {
                Ok(("podman".into(), spec.command.clone()))
            }
            fn build_exec_command(
                &self,
                _spec: &ContainerExecSpec,
            ) -> Result<(String, Vec<String>), ContainerError> {
                unreachable!()
            }
            fn remove_pod(&self, _pod_name: &str, _force: bool) -> Result<(), ContainerError> {
                if let Some(tx) = self.remove_started.lock().unwrap().take() {
                    let _ = tx.send(());
                }
                if let Some(rx) = self.allow_remove_finish.lock().unwrap().take() {
                    let _ = rx.recv_timeout(std::time::Duration::from_secs(2));
                }
                Ok(())
            }
            fn list_managed_pods(&self) -> Result<Vec<PodInfo>, ContainerError> {
                Ok(Vec::new())
            }
        }

        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let rt = Arc::new(BlockingTeardownRuntime {
            remove_started: Mutex::new(Some(started_tx)),
            allow_remove_finish: Mutex::new(Some(release_rx)),
            ensure_called: AtomicBool::new(false),
        });
        let provider = Arc::new(PodmanPodIsolationProvider::new(
            Arc::clone(&rt) as Arc<dyn ContainerRuntimePort>,
        ));

        let temp = tempfile::tempdir().expect("tempdir");
        let state_dir = temp.path().join("state");
        let mut prof = ProfileConfig::builtin_default();
        prof.name = "lock-test".to_string();
        prof.isolation = IsolationConfig {
            backend: grein_core::profiles::IsolationBackend::Podman,
            isolate_host_config: true,
            podman: Some(PodmanProfileConfig {
                image: "ghcr.io/grein/dev:1".into(),
                network: "none".into(),
                workspace_mount: WorkspaceMountMode::ReadOnly,
                encapsulate_shell: false,
                auth_mounts: Vec::new(),
                extra_args: Vec::new(),
            }),
        };

        // Seed the scope so teardown_scope executes remove_pod while holding the scope lock.
        provider
            .prepare_spawn(
                &prof,
                "scope-lock-1",
                temp.path(),
                AcpSpawnConfig::new("claude", Vec::<String>::new()),
                &state_dir,
            )
            .expect("initial prepare_spawn");
        rt.ensure_called.store(false, Ordering::SeqCst);

        let prov_teardown = Arc::clone(&provider);
        let teardown_handle = std::thread::spawn(move || prov_teardown.teardown_scope("scope-lock-1"));
        started_rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("teardown entered remove_pod");

        let prov_spawn = Arc::clone(&provider);
        let ws_path = temp.path().to_path_buf();
        let state_clone = state_dir.clone();
        let spawn_handle = std::thread::spawn(move || {
            prov_spawn.prepare_spawn(
                &prof,
                "scope-lock-1",
                &ws_path,
                AcpSpawnConfig::new("claude", Vec::<String>::new()),
                &state_clone,
            )
        });

        std::thread::sleep(std::time::Duration::from_millis(60));
        assert!(
            !rt.ensure_called.load(Ordering::SeqCst),
            "prepare_spawn must block on scope_lock until teardown_scope completes"
        );

        let _ = release_tx.send(());
        teardown_handle.join().unwrap().expect("teardown_scope");
        spawn_handle.join().unwrap().expect("prepare_spawn");
        assert!(rt.ensure_called.load(Ordering::SeqCst));
    }
}
