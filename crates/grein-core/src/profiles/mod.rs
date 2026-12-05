mod codec;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::error::{CoreError, Result};

pub use codec::{
    parse_profile_json, parse_profile_toml, render_mcp_servers_json, render_profile_json,
    render_profile_template_toml, render_profile_toml,
};

pub const DEFAULT_PROFILE_NAME: &str = "default";
const MAX_PROFILE_NAME_LEN: usize = 48;

fn default_true() -> bool {
    true
}

fn default_podman_network() -> String {
    "none".to_string()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BadgeTone {
    #[default]
    Info,
    Warning,
    Error,
    Accent,
}

impl BadgeTone {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Warning => "warning",
            Self::Error => "error",
            Self::Accent => "accent",
        }
    }
}

impl fmt::Display for BadgeTone {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum IsolationBackend {
    #[default]
    Host,
    Podman,
}

impl IsolationBackend {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Host => "host",
            Self::Podman => "podman",
        }
    }
}

impl fmt::Display for IsolationBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum WorkspaceMountMode {
    #[serde(rename = "ro")]
    ReadOnly,
    #[default]
    #[serde(rename = "rw")]
    ReadWrite,
}

impl WorkspaceMountMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::ReadOnly => "ro",
            Self::ReadWrite => "rw",
        }
    }
}

impl fmt::Display for WorkspaceMountMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct MountSpec {
    pub source: String,
    pub target: String,
    #[serde(default)]
    pub read_only: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PodmanProfileConfig {
    #[serde(default)]
    pub image: String,
    #[serde(default)]
    pub workspace_mount: WorkspaceMountMode,
    #[serde(default = "default_podman_network")]
    pub network: String,
    #[serde(default = "default_true")]
    pub encapsulate_shell: bool,
    #[serde(default)]
    pub auth_mounts: Vec<MountSpec>,
    #[serde(default)]
    pub extra_args: Vec<String>,
}

impl Default for PodmanProfileConfig {
    fn default() -> Self {
        Self {
            image: String::new(),
            workspace_mount: WorkspaceMountMode::ReadWrite,
            network: default_podman_network(),
            encapsulate_shell: true,
            auth_mounts: Vec::new(),
            extra_args: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IsolationConfig {
    #[serde(default)]
    pub backend: IsolationBackend,
    #[serde(default = "default_true")]
    pub isolate_host_config: bool,
    #[serde(default)]
    pub podman: Option<PodmanProfileConfig>,
}

impl Default for IsolationConfig {
    fn default() -> Self {
        Self {
            backend: IsolationBackend::Host,
            isolate_host_config: true,
            podman: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ProfilePolicyConfig {
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub allow_read_tools: Option<bool>,
    #[serde(default)]
    pub auto_allow_writes_in_worktrees: Option<bool>,
    #[serde(default)]
    pub allow_all: Option<bool>,
    #[serde(default)]
    pub allow_tools: Vec<String>,
    #[serde(default)]
    pub deny_tools: Vec<String>,
    #[serde(default)]
    pub allow_commands: Vec<String>,
    #[serde(default)]
    pub deny_commands: Vec<String>,
    #[serde(default)]
    pub allowed_command_prefixes: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum McpTransport {
    #[default]
    Stdio,
    Http,
    Sse,
    Container,
}

impl McpTransport {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Stdio => "stdio",
            Self::Http => "http",
            Self::Sse => "sse",
            Self::Container => "container",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct McpServerConfig {
    pub name: String,
    #[serde(default)]
    pub transport: McpTransport,
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub env_from_host: Vec<String>,
    #[serde(default)]
    pub image: Option<String>,
    #[serde(default)]
    pub network: Option<String>,
    #[serde(default)]
    pub read_only_root: bool,
    #[serde(default)]
    pub mounts: Vec<MountSpec>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ProfileSummary {
    pub name: String,
    #[serde(default)]
    pub badge: Option<String>,
    #[serde(default)]
    pub badge_tone: BadgeTone,
    #[serde(default)]
    pub prompt_on_enter: bool,
    #[serde(default)]
    pub backend: String,
    #[serde(default)]
    pub mcp_count: usize,
    #[serde(default)]
    pub is_default: bool,
    #[serde(default)]
    pub description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ProfileConfig {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub badge: Option<String>,
    #[serde(default)]
    pub badge_tone: BadgeTone,
    #[serde(default)]
    pub prompt_on_enter: bool,
    #[serde(default)]
    pub default_agent_provider: Option<String>,
    #[serde(default)]
    pub isolation: IsolationConfig,
    #[serde(default)]
    pub policy: ProfilePolicyConfig,
    #[serde(default)]
    pub mcp_servers: Vec<McpServerConfig>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub env_from_host: Vec<String>,
    #[serde(default)]
    pub env_remove: Vec<String>,
}

pub fn validate_profile_name(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(CoreError::SyncError(
            "profile name cannot be empty".to_string(),
        ));
    }
    if trimmed.len() > MAX_PROFILE_NAME_LEN {
        return Err(CoreError::SyncError(format!(
            "profile name '{trimmed}' exceeds maximum length of {MAX_PROFILE_NAME_LEN} characters"
        )));
    }
    if !trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return Err(CoreError::SyncError(format!(
            "invalid profile name '{trimmed}'; expected [a-zA-Z0-9_-]{{1,{MAX_PROFILE_NAME_LEN}}}"
        )));
    }
    Ok(trimmed.to_ascii_lowercase())
}

fn validate_mounts(context: &str, mounts: &[MountSpec]) -> Result<()> {
    for mount in mounts {
        if mount.source.trim().is_empty() {
            return Err(CoreError::SyncError(format!(
                "{context}: mount source cannot be empty"
            )));
        }
        if mount.target.trim().is_empty() {
            return Err(CoreError::SyncError(format!(
                "{context}: mount target cannot be empty"
            )));
        }
    }
    Ok(())
}

fn validate_env_keys(context: &str, keys: &[String]) -> Result<()> {
    for key in keys {
        if key.trim().is_empty() {
            return Err(CoreError::SyncError(format!(
                "{context}: environment variable name cannot be empty"
            )));
        }
    }
    Ok(())
}

impl ProfileConfig {
    pub fn builtin_default() -> Self {
        Self {
            name: DEFAULT_PROFILE_NAME.to_string(),
            description: None,
            badge: None,
            badge_tone: BadgeTone::Info,
            prompt_on_enter: false,
            default_agent_provider: None,
            isolation: IsolationConfig {
                backend: IsolationBackend::Host,
                isolate_host_config: false,
                podman: None,
            },
            policy: ProfilePolicyConfig::default(),
            mcp_servers: Vec::new(),
            env: BTreeMap::new(),
            env_from_host: Vec::new(),
            env_remove: Vec::new(),
        }
    }

    pub fn effective_badge(&self) -> Option<String> {
        if let Some(explicit) = self
            .badge
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(explicit.to_string());
        }
        let normalized_name = self.name.trim();
        if normalized_name.is_empty() || normalized_name.eq_ignore_ascii_case(DEFAULT_PROFILE_NAME)
        {
            None
        } else {
            Some(normalized_name.to_ascii_uppercase())
        }
    }

    pub fn validate(&self) -> Result<()> {
        validate_profile_name(&self.name)?;

        if self.isolation.backend == IsolationBackend::Podman {
            let podman = self.isolation.podman.as_ref().ok_or_else(|| {
                CoreError::SyncError(
                    "podman isolation backend requires [isolation.podman] configuration".to_string(),
                )
            })?;
            if podman.image.trim().is_empty() {
                return Err(CoreError::SyncError(
                    "podman isolation requires a non-empty container image".to_string(),
                ));
            }
            if podman.network.trim().is_empty() {
                return Err(CoreError::SyncError(
                    "podman network mode cannot be empty".to_string(),
                ));
            }
            validate_mounts("podman auth_mounts", &podman.auth_mounts)?;
        } else if let Some(podman) = &self.isolation.podman {
            validate_mounts("podman auth_mounts", &podman.auth_mounts)?;
        }

        let mut seen_mcp = BTreeSet::new();
        for server in &self.mcp_servers {
            let server_name = server.name.trim();
            if server_name.is_empty() {
                return Err(CoreError::SyncError(
                    "mcp_servers entry name cannot be empty".to_string(),
                ));
            }
            if !seen_mcp.insert(server_name.to_string()) {
                return Err(CoreError::SyncError(format!(
                    "duplicate mcp_servers entry '{server_name}'"
                )));
            }
            match server.transport {
                McpTransport::Stdio => {
                    if server
                        .command
                        .as_deref()
                        .map(str::trim)
                        .is_none_or(str::is_empty)
                    {
                        return Err(CoreError::SyncError(format!(
                            "stdio MCP server '{server_name}' requires a non-empty command"
                        )));
                    }
                }
                McpTransport::Http | McpTransport::Sse => {
                    if server
                        .url
                        .as_deref()
                        .map(str::trim)
                        .is_none_or(str::is_empty)
                    {
                        return Err(CoreError::SyncError(format!(
                            "{} MCP server '{server_name}' requires a non-empty url",
                            server.transport.as_str()
                        )));
                    }
                }
                McpTransport::Container => {
                    if server
                        .image
                        .as_deref()
                        .map(str::trim)
                        .is_none_or(str::is_empty)
                    {
                        return Err(CoreError::SyncError(format!(
                            "container MCP server '{server_name}' requires a non-empty image"
                        )));
                    }
                }
            }
            validate_mounts(&format!("mcp_servers.{server_name}"), &server.mounts)?;
            validate_env_keys(
                &format!("mcp_servers.{server_name}.env_from_host"),
                &server.env_from_host,
            )?;
        }

        validate_env_keys("profile.env_from_host", &self.env_from_host)?;
        validate_env_keys("profile.env_remove", &self.env_remove)?;
        Ok(())
    }

    pub fn normalize(&mut self) -> Result<()> {
        self.name = validate_profile_name(&self.name)?;
        self.validate()
    }

    pub fn summary(&self, is_default: bool) -> ProfileSummary {
        ProfileSummary {
            name: self.name.trim().to_ascii_lowercase(),
            badge: self.effective_badge(),
            badge_tone: self.badge_tone,
            prompt_on_enter: self.prompt_on_enter,
            backend: self.isolation.backend.as_str().to_string(),
            mcp_count: self.mcp_servers.len(),
            is_default,
            description: self.description.clone(),
        }
    }
}
