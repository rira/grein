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

    let tmp_name = format!(
        ".mcp-{}-{}.tmp",
        std::process::id(),
        grein_core::model::NodeId::new().0
    );
    let tmp_path = parent.join(tmp_name);
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts
        .open(&tmp_path)
        .map_err(|e| format!("failed to create temp file {}: {e}", tmp_path.display()))?;
    if let Err(err) = file
        .write_all(json.as_bytes())
        .and_then(|_| file.sync_all())
    {
        drop(file);
        let _ = std::fs::remove_file(&tmp_path);
        return Err(format!("failed to write {}: {err}", tmp_path.display()));
    }
    drop(file);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Err(err) = std::fs::set_permissions(&tmp_path, std::fs::Permissions::from_mode(0o600))
        {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(format!("failed to chmod {}: {err}", tmp_path.display()));
        }
    }

    if let Err(err) = std::fs::rename(&tmp_path, path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(format!("failed to rename {} to {}: {err}", tmp_path.display(), path.display()));
    }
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
        }
    }

    pub fn with_container_runtime(container_runtime: Arc<dyn ContainerRuntimePort>) -> Self {
        Self { container_runtime }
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
        }

        Ok(PreparedSpawn {
            spawn_config: base_spawn,
            mcp_servers,
            pod_name: None,
        })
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
    armed: bool,
}

impl<'a> PodSpawnRollbackGuard<'a> {
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for PodSpawnRollbackGuard<'_> {
    fn drop(&mut self) {
        if !self.armed {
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
        }
    }

    pub fn pod_name_for_scope(&self, scope_key: &str) -> Option<String> {
        self.managed_pods
            .lock()
            .ok()
            .and_then(|map| map.get(scope_key).map(|s| s.pod_name.clone()))
    }
}

impl AgentIsolationPort for PodmanPodIsolationProvider {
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
            armed: true,
        };

        if let Ok(mut pods) = self.managed_pods.lock() {
            pods.insert(
                scope_key.to_string(),
                ManagedPodScope {
                    pod_name: pod_name.clone(),
                    mcp_json_path: Some(mcp_json_path.clone()),
                },
            );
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
        })
    }

    fn teardown_scope(&self, scope_key: &str) -> Result<(), String> {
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
}
