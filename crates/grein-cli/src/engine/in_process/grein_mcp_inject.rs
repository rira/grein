use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use grein_acp::{AcpEnvVar, AcpMcpServer};

use super::super::ports::PreparedSpawn;
use super::{EngineRuntime, InProcessEngine};
use crate::mcp::{ENV_DAEMON_SOCKET, ENV_THREAD_ID, ENV_WORKSPACE_ROOT};

pub(crate) const ENV_MCP_AUTO_INJECT: &str = "GREIN_MCP_AUTO_INJECT";
pub(crate) const INJECTED_GREIN_MCP_SERVER_NAME: &str = "grein";
const FORWARDED_OPTIONAL_ENV_VARS: &[&str] =
    &["GREIN_STATE_DIR", "GREIN_RUNTIME_DIR", "GREIN_CONFIG_DB"];
const LINUX_DELETED_SUFFIX: &str = " (deleted)";

impl InProcessEngine {
    pub fn set_daemon_socket_path(&self, socket_path: PathBuf) {
        if let Ok(mut guard) = self.runtime.daemon_socket_path.lock() {
            *guard = Some(socket_path);
        }
    }
}

impl EngineRuntime {
    pub(super) fn daemon_socket_path(&self) -> Option<PathBuf> {
        self.daemon_socket_path
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|p| p.into_inner().clone())
    }
}

#[must_use]
pub(crate) fn is_auto_inject_disabled(raw: Option<&str>) -> bool {
    raw.map(|v| v.trim().to_ascii_lowercase())
        .is_some_and(|lower| matches!(lower.as_str(), "0" | "false" | "no" | "off"))
}

#[must_use]
pub(crate) fn strip_linux_deleted_suffix(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    match raw.strip_suffix(LINUX_DELETED_SUFFIX) {
        Some(cleaned) if !cleaned.is_empty() => PathBuf::from(cleaned),
        _ => path.to_path_buf(),
    }
}

#[must_use]
pub(crate) fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

#[must_use]
pub(crate) fn find_executable_in_path(bin_name: &str, path_env: Option<&OsStr>) -> Option<PathBuf> {
    let path_os = path_env?;
    for dir in std::env::split_paths(path_os) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        let candidate = dir.join(bin_name);
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    None
}

#[must_use]
pub(crate) fn resolve_grein_executable_with(
    bin_override: Option<&Path>,
    current_exe: Option<&Path>,
    path_env: Option<&OsStr>,
) -> Option<PathBuf> {
    if let Some(override_path) = bin_override.filter(|p| !p.as_os_str().is_empty()) {
        return Some(override_path.to_path_buf());
    }
    if let Some(raw_exe) = current_exe {
        let candidate = strip_linux_deleted_suffix(raw_exe);
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    find_executable_in_path("grein", path_env)
}

fn mcp_server_name(server: &AcpMcpServer) -> &str {
    match server {
        AcpMcpServer::Stdio { name, .. }
        | AcpMcpServer::Http { name, .. }
        | AcpMcpServer::Sse { name, .. } => name.as_str(),
    }
}

fn has_grein_mcp_server(servers: &[AcpMcpServer]) -> bool {
    servers.iter().any(|s| {
        mcp_server_name(s)
            .trim()
            .eq_ignore_ascii_case(INJECTED_GREIN_MCP_SERVER_NAME)
    })
}

fn build_injected_env<F>(
    daemon_socket_path: &Path,
    thread_id: &str,
    workspace_root: &Path,
    env_lookup: F,
) -> Vec<AcpEnvVar>
where
    F: Fn(&str) -> Option<String>,
{
    let mut env = vec![AcpEnvVar {
        name: ENV_DAEMON_SOCKET.to_string(),
        value: daemon_socket_path.to_string_lossy().into_owned(),
    }];
    let tid = thread_id.trim();
    if !tid.is_empty() {
        env.push(AcpEnvVar {
            name: ENV_THREAD_ID.to_string(),
            value: tid.to_string(),
        });
    }
    let ws = workspace_root.to_string_lossy();
    let ws_trimmed = ws.trim();
    if !ws_trimmed.is_empty() {
        env.push(AcpEnvVar {
            name: ENV_WORKSPACE_ROOT.to_string(),
            value: ws_trimmed.to_string(),
        });
    }
    for key in FORWARDED_OPTIONAL_ENV_VARS {
        if let Some(val) = env_lookup(key) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                env.push(AcpEnvVar {
                    name: (*key).to_string(),
                    value: trimmed.to_string(),
                });
            }
        }
    }
    env
}

pub(crate) struct GreinMcpInjectContext<'a> {
    pub(crate) daemon_socket_path: Option<&'a Path>,
    pub(crate) bin_override: Option<&'a Path>,
    pub(crate) thread_id: &'a str,
    pub(crate) workspace_root: &'a Path,
    pub(crate) auto_inject_env: Option<&'a str>,
    pub(crate) current_exe: Option<&'a Path>,
    pub(crate) path_env: Option<&'a OsStr>,
}

pub(crate) fn maybe_inject_grein_mcp_server_with<F>(
    prepared: &mut PreparedSpawn,
    ctx: &GreinMcpInjectContext<'_>,
    env_lookup: F,
) -> bool
where
    F: Fn(&str) -> Option<String>,
{
    if is_auto_inject_disabled(ctx.auto_inject_env) {
        return false;
    }
    if prepared.pod_name.is_some() {
        return false;
    }
    if has_grein_mcp_server(&prepared.mcp_servers) {
        return false;
    }
    let Some(socket_path) = ctx.daemon_socket_path.filter(|p| !p.as_os_str().is_empty()) else {
        return false;
    };
    let Some(exe) = resolve_grein_executable_with(ctx.bin_override, ctx.current_exe, ctx.path_env)
    else {
        tracing::warn!("skipping grein MCP auto-injection: unable to locate grein executable");
        return false;
    };

    let env = build_injected_env(socket_path, ctx.thread_id, ctx.workspace_root, env_lookup);
    prepared.mcp_servers.push(AcpMcpServer::Stdio {
        name: INJECTED_GREIN_MCP_SERVER_NAME.to_string(),
        command: exe.to_string_lossy().into_owned(),
        args: vec!["mcp".to_string()],
        env,
    });
    true
}

pub(super) struct GreinMcpBlockingInput<'a> {
    pub(super) daemon_socket_path: Option<&'a Path>,
    pub(super) bin_override: Option<&'a Path>,
    pub(super) thread_id: &'a str,
    pub(super) workspace_root: &'a Path,
}

pub(super) fn maybe_inject_grein_mcp_server_blocking(
    prepared: &mut PreparedSpawn,
    input: &GreinMcpBlockingInput<'_>,
) {
    let auto_inject_env = std::env::var(ENV_MCP_AUTO_INJECT).ok();
    let current_exe = std::env::current_exe().ok();
    let path_env = std::env::var_os("PATH");
    let ctx = GreinMcpInjectContext {
        daemon_socket_path: input.daemon_socket_path,
        bin_override: input.bin_override,
        thread_id: input.thread_id,
        workspace_root: input.workspace_root,
        auto_inject_env: auto_inject_env.as_deref(),
        current_exe: current_exe.as_deref(),
        path_env: path_env.as_deref(),
    };
    let _ = maybe_inject_grein_mcp_server_with(prepared, &ctx, |key| std::env::var(key).ok());
}

#[cfg(test)]
#[path = "tests_grein_mcp_inject.rs"]
mod tests;
