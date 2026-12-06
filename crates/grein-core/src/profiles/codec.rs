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
    let (top_raw, tables_raw) = match base.find("\n[") {
        Some(idx) => (&base[..idx], &base[idx + 1..]),
        None => (base.as_str(), ""),
    };

    let top_lines: Vec<&str> = top_raw
        .lines()
        .filter(|line| {
            let trimmed = line.trim();
            !(cfg.mcp_servers.is_empty() && trimmed == "mcp_servers = []")
                && !(cfg.env_from_host.is_empty() && trimmed == "env_from_host = []")
                && !(cfg.env_remove.is_empty() && trimmed == "env_remove = []")
        })
        .collect();

    let mut top_ref = String::from(
        "# ── Reference template (uncomment and customize as needed) ───────────────────\n",
    );
    if cfg.badge.is_none() {
        top_ref.push_str("# badge = \"PROD-RO\"                  # Short tag shown on non-default roots/status bar\n");
    }
    if cfg.default_agent_provider.is_none() {
        top_ref.push_str("# default_agent_provider = \"claude\"  # Optional preferred ACP provider\n");
    }
    if cfg.env_from_host.is_empty() {
        top_ref.push_str("# env_from_host = [\"API_KEY\"]\n");
    }
    if cfg.env_remove.is_empty() {
        top_ref.push_str("# env_remove = [\"PROD_RW_TOKEN\"]\n");
    }

    let mut filtered_tables = String::new();
    let mut skip_empty_section = false;
    for line in tables_raw.lines() {
        let trimmed = line.trim();
        if trimmed == "[policy]" && cfg.policy == Default::default() {
            skip_empty_section = true;
            continue;
        }
        if trimmed == "[env]" && cfg.env.is_empty() {
            skip_empty_section = true;
            continue;
        }
        if trimmed.starts_with('[') {
            skip_empty_section = false;
        }
        if !skip_empty_section {
            filtered_tables.push_str(line);
            filtered_tables.push('\n');
        }
    }

    let section_ref = r#"# [isolation.podman]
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
"#;

    let mut out = top_lines.join("\n");
    out.push('\n');
    out.push_str(&top_ref);
    if !filtered_tables.trim().is_empty() {
        out.push('\n');
        out.push_str(filtered_tables.trim_end());
        out.push('\n');
    }
    out.push('\n');
    out.push_str(section_ref);
    Ok(out)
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

fn render_container_args(
    server: &McpServerConfig,
    resolved_env: &BTreeMap<String, String>,
) -> Option<Vec<String>> {
    let image = server
        .image
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.starts_with('-') && !s.contains('\0'))?;

    let mut args = vec![
        "run".to_string(),
        "--rm".to_string(),
        "-i".to_string(),
        "--cap-drop=ALL".to_string(),
    ];
    if let Some(network) = server
        .network
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if network.contains(':') || network.contains('\0') || network.starts_with('-') {
            return None;
        }
        args.push("--network".to_string());
        args.push(network.to_string());
    }
    if server.read_only_root {
        args.push("--read-only".to_string());
    }
    for mount in &server.mounts {
        let src = mount.source.trim();
        let dst = mount.target.trim();
        if src.is_empty()
            || dst.is_empty()
            || src.contains(':')
            || dst.contains(':')
            || src.contains('\0')
            || dst.contains('\0')
            || src.starts_with('-')
            || dst.starts_with('-')
        {
            return None;
        }
        let spec = if mount.read_only {
            format!("{src}:{dst}:ro")
        } else {
            format!("{src}:{dst}")
        };
        args.push("-v".to_string());
        args.push(spec);
    }
    for key in resolved_env.keys() {
        args.push("-e".to_string());
        args.push(key.clone());
    }
    args.push(image.to_string());
    if let Some(cmd) = server
        .command
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        args.push(cmd.to_string());
    }
    args.extend(server.args.iter().cloned());
    Some(args)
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
                let Some(args) = render_container_args(server, &resolved_env) else {
                    tracing::warn!(
                        server = %server.name,
                        "skipping invalid container MCP server configuration"
                    );
                    continue;
                };
                obj.insert("command".to_string(), Value::String("podman".to_string()));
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
