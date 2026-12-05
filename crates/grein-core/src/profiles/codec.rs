use std::collections::BTreeMap;

use serde_json::{Map, Value};

use crate::error::{CoreError, Result};

use super::{McpServerConfig, McpTransport, ProfileConfig};

pub fn parse_profile_toml(raw: &str) -> Result<ProfileConfig> {
    let cleaned = raw.trim_start_matches('\u{feff}');
    let mut cfg: ProfileConfig = toml::from_str(cleaned)
        .map_err(|err| CoreError::SyncError(format!("invalid profile TOML: {err}")))?;
    cfg.normalize()?;
    Ok(cfg)
}

pub fn render_profile_toml(cfg: &ProfileConfig) -> Result<String> {
    toml::to_string_pretty(cfg)
        .map_err(|err| CoreError::SyncError(format!("failed to serialize profile TOML: {err}")))
}

/// Renders a profile as TOML together with commented reference sections showing all
/// available configuration options (MCP transports, Podman encapsulation, policy globs,
/// and env overrides) so new and default profiles serve as self-documenting templates.
pub fn render_profile_template_toml(cfg: &ProfileConfig) -> Result<String> {
    let base = render_profile_toml(cfg)?;
    let reference = r#"
# ── Reference template (uncomment and customize as needed) ───────────────────
# badge = "PROD-RO"                  # Short tag shown on non-default roots/status bar
# badge_tone = "info"                # info | warning | error | accent
# prompt_on_enter = false            # Require y/n confirm when crossing into this root
# default_agent_provider = "claude"  # Optional preferred ACP provider
#
# [isolation]
# backend = "host"                   # "host" (isolated MCP/env) | "podman" (pod per root)
# isolate_host_config = true         # Write scoped mcp.json + GREIN_MCP_CONFIG per root
#
# [isolation.podman]
# image = "ghcr.io/your-org/agent:latest"
# workspace_mount = "rw"             # "ro" | "rw"
# network = "none"                   # Pod network ("none", "bridge", etc.)
# encapsulate_shell = true           # Run >! shells and !cmd inside the pod
# auth_mounts = [{ source = "~/.claude", target = "/root/.claude", read_only = true }]
#
# [policy]
# mode = "safe"                      # safe | ask | auto
# allow_read_tools = true
# auto_allow_writes_in_worktrees = true
# allow_tools = ["mcp__prod_ro__*"]
# deny_tools = ["mcp__prod_rw__*"]
# deny_commands = ["kubectl delete *"]
#
# [[mcp_servers]]
# name = "prod_ro"
# transport = "stdio"                # stdio | http | sse | container
# command = "my-mcp-server"
# args = ["--readonly"]
# env_from_host = ["PROD_RO_TOKEN"]  # Referenced at launch; secrets stay out of grein.db
#
# [[mcp_servers]]
# name = "boxed_db"
# transport = "container"
# image = "ghcr.io/your-org/mcp-db:latest"
# network = "none"
# read_only_root = true
# env_from_host = ["DB_URL"]
#
# [env]
# DB_MODE = "readonly"
# env_from_host = ["API_KEY"]
# env_remove = ["PROD_RW_TOKEN"]
"#;
    Ok(format!("{}\n{}", base.trim_end(), reference.trim_start_matches('\n')))
}

pub fn parse_profile_json(raw: &str) -> Result<ProfileConfig> {
    let cleaned = raw.trim_start_matches('\u{feff}');
    let mut cfg: ProfileConfig = serde_json::from_str(cleaned)?;
    cfg.normalize()?;
    Ok(cfg)
}

pub fn render_profile_json(cfg: &ProfileConfig) -> Result<String> {
    Ok(serde_json::to_string_pretty(cfg)?)
}

fn resolve_server_env(
    server: &McpServerConfig,
    host_env: &BTreeMap<String, String>,
) -> BTreeMap<String, String> {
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
    resolved
}

fn render_container_args(server: &McpServerConfig, resolved_env: &BTreeMap<String, String>) -> Vec<String> {
    let mut args = vec!["run".to_string(), "--rm".to_string(), "-i".to_string()];
    if let Some(network) = server
        .network
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        args.push("--network".to_string());
        args.push(network.to_string());
    }
    if server.read_only_root {
        args.push("--read-only".to_string());
    }
    for mount in &server.mounts {
        let spec = if mount.read_only {
            format!("{}:{}:ro", mount.source, mount.target)
        } else {
            format!("{}:{}", mount.source, mount.target)
        };
        args.push("-v".to_string());
        args.push(spec);
    }
    for key in resolved_env.keys() {
        args.push("-e".to_string());
        args.push(key.clone());
    }
    if let Some(image) = server
        .image
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        args.push(image.to_string());
    }
    args.extend(server.args.iter().cloned());
    args
}

pub fn render_mcp_servers_json(
    servers: &[McpServerConfig],
    host_env: &BTreeMap<String, String>,
) -> String {
    let mut entries: BTreeMap<String, Value> = BTreeMap::new();

    for server in servers {
        let resolved_env = resolve_server_env(server, host_env);
        let mut obj = Map::new();

        match server.transport {
            McpTransport::Stdio => {
                if let Some(cmd) = server.command.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    obj.insert("command".to_string(), Value::String(cmd.to_string()));
                }
                obj.insert(
                    "args".to_string(),
                    Value::Array(server.args.iter().cloned().map(Value::String).collect()),
                );
                if !resolved_env.is_empty() {
                    let env_map: Map<String, Value> = resolved_env
                        .into_iter()
                        .map(|(k, v)| (k, Value::String(v)))
                        .collect();
                    obj.insert("env".to_string(), Value::Object(env_map));
                }
            }
            McpTransport::Http | McpTransport::Sse => {
                obj.insert(
                    "type".to_string(),
                    Value::String(server.transport.as_str().to_string()),
                );
                if let Some(url) = server.url.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    obj.insert("url".to_string(), Value::String(url.to_string()));
                }
                if !server.headers.is_empty() {
                    let header_map: Map<String, Value> = server
                        .headers
                        .iter()
                        .map(|(k, v)| (k.clone(), Value::String(v.clone())))
                        .collect();
                    obj.insert("headers".to_string(), Value::Object(header_map));
                }
                if !resolved_env.is_empty() {
                    let env_map: Map<String, Value> = resolved_env
                        .into_iter()
                        .map(|(k, v)| (k, Value::String(v)))
                        .collect();
                    obj.insert("env".to_string(), Value::Object(env_map));
                }
            }
            McpTransport::Container => {
                let (cmd, args) = match server
                    .command
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    Some(custom_cmd) => (custom_cmd.to_string(), server.args.clone()),
                    None => ("podman".to_string(), render_container_args(server, &resolved_env)),
                };
                obj.insert("command".to_string(), Value::String(cmd));
                obj.insert(
                    "args".to_string(),
                    Value::Array(args.into_iter().map(Value::String).collect()),
                );
                if !resolved_env.is_empty() {
                    let env_map: Map<String, Value> = resolved_env
                        .into_iter()
                        .map(|(k, v)| (k, Value::String(v)))
                        .collect();
                    obj.insert("env".to_string(), Value::Object(env_map));
                }
            }
        }

        entries.insert(server.name.trim().to_string(), Value::Object(obj));
    }

    let servers_map: Map<String, Value> = entries.into_iter().collect();
    let mut root = Map::new();
    root.insert("mcpServers".to_string(), Value::Object(servers_map));

    serde_json::to_string_pretty(&Value::Object(root)).unwrap_or_else(|_| "{}".to_string())
}
