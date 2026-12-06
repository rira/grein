use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use grein_acp::{
    AcpConfigOption, AcpPermissionOption, AcpSessionInfo, AgentDriver, AgentDriverError,
    AgentDriverFactory,
};
use grein_core::model::{AuthorRole, ConversationNode, NodeId, Thread, ThreadKind};
pub use grein_core::port::dto::{
    AgentConfigChoice, AgentConfigOption, AgentMetaEntry, AgentProviderInfo,
    EngineControlEvent as EngineEvent, ImageAttachment, PermissionDecisionPayload,
    PermissionDecisionScope, SessionSnapshot, ShellCommandResult, ThreadSummary, TranscriptEntry,
    TurnDispatchResult,
};
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::discovery::{claude_acp_args, discover_acp_agents, AcpAgentKind};
use crate::subagent_watch::SubagentObserverPort;

pub(super) const INTERNAL_ROOT_CONTENT: &str = "Session initialized";
pub(super) const ACP_SYSTEM_PROMPT_MAX_CHARS: usize = 32_000;
pub(super) const SHELL_COMMAND_TIMEOUT: Duration = Duration::from_secs(30);
pub(super) const SHELL_MAX_OUTPUT_BYTES: usize = 65_536;
pub(super) const UNSOLICITED_QUIET_TIMEOUT: Duration = Duration::from_millis(1500);
pub(super) const CLOSE_SESSION_TIMEOUT: Duration = Duration::from_millis(250);
pub(super) const PTY_COALESCE_WINDOW: Duration = Duration::from_millis(16);
pub(super) const PTY_CWD_POLL_INTERVAL: Duration = Duration::from_millis(500);
pub(super) const INLINE_PTY_WRITE_MAX_BYTES: usize = 4096;

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error("storage error: {0}")]
    Storage(String),
    #[error("transport error: {0}")]
    Transport(String),
    #[error("protocol error: {0}")]
    Protocol(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("invalid params: {0}")]
    InvalidParams(String),
}

impl EngineError {
    pub(super) fn rpc_code(&self) -> i64 {
        match self {
            Self::InvalidParams(_) => -32602,
            Self::NotFound(_) => -32004,
            Self::Protocol(_) => -32600,
            Self::Storage(_) | Self::Transport(_) => -32000,
        }
    }
}

pub(super) fn storage_err(err: impl std::fmt::Display) -> EngineError {
    EngineError::Storage(err.to_string())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcpBackendConfig {
    pub command: String,
    pub args: Vec<String>,
    pub auth_method: Option<String>,
    pub cwd: PathBuf,
}

#[derive(Clone)]
pub struct RegisteredAgentProvider {
    pub id: String,
    pub plugin_id: String,
    pub display_name: String,
    pub kind: String,
    pub available: bool,
    pub executable: Option<String>,
    pub args: Vec<String>,
    pub auth_method: Option<String>,
    pub install_hint: Option<String>,
    pub driver_factory: Arc<dyn AgentDriverFactory>,
    pub subagent_observer: Arc<dyn SubagentObserverPort>,
}

impl RegisteredAgentProvider {
    pub fn acp_config(&self, cwd: &Path) -> Option<AcpBackendConfig> {
        if !self.available {
            return None;
        }
        let cmd = self
            .executable
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())?;
        Some(AcpBackendConfig {
            command: cmd.to_string(),
            args: self.args.clone(),
            auth_method: self.auth_method.clone(),
            cwd: cwd.to_path_buf(),
        })
    }

    pub fn to_info(&self, is_default: bool) -> AgentProviderInfo {
        AgentProviderInfo {
            id: self.id.clone(),
            plugin_id: self.plugin_id.clone(),
            display_name: self.display_name.clone(),
            kind: self.kind.clone(),
            available: self.available,
            executable: self.executable.clone(),
            is_default,
            install_hint: self.install_hint.clone(),
        }
    }
}

impl AcpBackendConfig {
    pub fn discover_default(cwd: PathBuf) -> Option<Self> {
        let bin_env = std::env::var("GREIN_ACP_BIN").ok();
        let args_env = std::env::var("GREIN_ACP_ARGS").ok();
        let auth_env = std::env::var("GREIN_ACP_AUTH_METHOD").ok();
        Self::discover_default_from(cwd, bin_env, args_env, auth_env, None)
    }

    pub fn discover_default_from(
        cwd: PathBuf,
        bin_env: Option<String>,
        args_env: Option<String>,
        auth_env: Option<String>,
        search_path: Option<&str>,
    ) -> Option<Self> {
        let auth_override = auth_env.map(|raw| {
            let trimmed = raw.trim().to_string();
            (!trimmed.is_empty()).then_some(trimmed)
        });

        if let Some(bin) = bin_env {
            let command = bin.trim();
            if command.is_empty() {
                return None;
            }
            let args = args_env
                .map(|raw| raw.split_whitespace().map(str::to_string).collect())
                .unwrap_or_default();
            return Some(Self {
                command: command.to_string(),
                args,
                auth_method: auth_override.unwrap_or(None),
                cwd,
            });
        }

        let agents = discover_acp_agents(search_path);
        if let Some(agy) = agents.iter().find(|a| a.kind == AcpAgentKind::Agy) {
            return Some(Self {
                command: agy.executable_path.to_string_lossy().into_owned(),
                args: vec!["acp".to_string(), "--stdio".to_string()],
                auth_method: auth_override.unwrap_or_else(|| Some("oauth-personal".to_string())),
                cwd,
            });
        }
        if let Some(claude) = agents.iter().find(|a| a.kind == AcpAgentKind::Claude) {
            return Some(Self {
                command: claude.executable_path.to_string_lossy().into_owned(),
                args: if claude.args.is_empty() {
                    claude_acp_args(&claude.executable_path)
                } else {
                    claude.args.clone()
                },
                auth_method: auth_override.unwrap_or(None),
                cwd,
            });
        }
        None
    }
}

pub(super) fn parse_typed_id<T: DeserializeOwned>(raw: &str) -> Option<T> {
    let trimmed = raw.trim();
    let normalized = trimmed
        .strip_prefix("ThreadId(")
        .or_else(|| trimmed.strip_prefix("NodeId("))
        .and_then(|s| s.strip_suffix(')'))
        .unwrap_or(trimmed);
    serde_json::from_value(Value::String(normalized.to_string())).ok()
}

pub fn slugify_anchor(title: &str) -> String {
    let mut slug = String::with_capacity(title.len());
    let mut prev_dash = false;
    for c in title.chars() {
        if c.is_alphanumeric() {
            slug.extend(c.to_lowercase());
            prev_dash = false;
        } else if !prev_dash && !slug.is_empty() {
            slug.push('-');
            prev_dash = true;
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    if slug.is_empty() {
        "branch".to_string()
    } else {
        slug
    }
}

pub fn truncate_chars_with_ellipsis(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_string();
    }
    if max_chars <= 3 {
        return text.chars().take(max_chars).collect();
    }
    let mut out: String = text.chars().take(max_chars - 3).collect();
    out.push_str("...");
    out
}

pub(super) fn is_internal_root_node(node: &ConversationNode) -> bool {
    node.parent_id.is_none()
        && node.role == AuthorRole::System
        && (node.content.is_empty() || node.content == INTERNAL_ROOT_CONTENT)
}

pub(super) fn normalize_custom_name(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

pub(super) fn thread_to_summary(thread: &Thread, is_first: bool) -> ThreadSummary {
    let title = if !thread.title.trim().is_empty() {
        thread.title.clone()
    } else if thread.kind == ThreadKind::Terminal {
        "Terminal".to_string()
    } else if thread.kind == ThreadKind::Group {
        "Group".to_string()
    } else if is_first {
        "Main".to_string()
    } else {
        "Branch".to_string()
    };
    ThreadSummary {
        thread_id: thread.id.0.to_string(),
        title,
        custom_name: normalize_custom_name(thread.custom_name.as_deref()),
        agent_provider: thread.agent_provider.clone(),
        profile_id: thread.profile_id.clone(),
        parent_node_id: thread.parent_node_id.0.to_string(),
        active_leaf_id: thread.active_leaf_id.0.to_string(),
        merged: thread.merged,
        status: thread.status,
    }
}

pub(super) fn node_to_transcript_entry(node: &ConversationNode) -> TranscriptEntry {
    TranscriptEntry {
        node_id: node.id.0.to_string(),
        role: node.role.to_string(),
        content: node.content.clone(),
    }
}

pub(super) fn select_permission_option(options: &[AcpPermissionOption], approved: bool) -> String {
    select_permission_option_for_payload(options, &PermissionDecisionPayload::simple("", approved))
}

pub(super) fn select_permission_option_for_payload(
    options: &[AcpPermissionOption],
    payload: &PermissionDecisionPayload,
) -> String {
    if let Some(explicit) = payload
        .option_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if options.iter().any(|o| o.option_id == explicit) {
            return explicit.to_string();
        }
    }

    let scoped_persistent = matches!(
        payload.scope,
        Some(
            PermissionDecisionScope::Always
                | PermissionDecisionScope::Session
                | PermissionDecisionScope::Thread
                | PermissionDecisionScope::Deny
        )
    );

    if payload.allow {
        let preferred = if scoped_persistent {
            options
                .iter()
                .find(|o| o.kind == "allow_always" || o.option_id == "allow_always")
                .or_else(|| {
                    options
                        .iter()
                        .find(|o| o.kind == "allow_once" || o.option_id == "allow_once")
                })
        } else {
            options
                .iter()
                .find(|o| o.kind == "allow_once" || o.option_id == "allow_once")
        };
        preferred
            .or_else(|| {
                options
                    .iter()
                    .find(|o| o.kind.starts_with("allow") || o.option_id == "allow")
            })
            .map(|o| o.option_id.clone())
            .unwrap_or_else(|| "allow".to_string())
    } else {
        let preferred = if scoped_persistent {
            options
                .iter()
                .find(|o| o.kind == "reject_always" || o.option_id == "reject_always")
                .or_else(|| {
                    options
                        .iter()
                        .find(|o| o.kind == "reject_once" || o.option_id == "reject_once")
                })
        } else {
            options
                .iter()
                .find(|o| o.kind == "reject_once" || o.option_id == "reject_once")
        };
        preferred
            .or_else(|| {
                options
                    .iter()
                    .find(|o| o.kind.starts_with("reject") || o.option_id == "deny")
            })
            .map(|o| o.option_id.clone())
            .unwrap_or_else(|| "deny".to_string())
    }
}

pub(super) fn format_permission_description(tool_name: &str, title: &str, args: &Value) -> String {
    let tool_trimmed = tool_name.trim();
    let title_trimmed = title.trim();
    match (tool_trimmed.is_empty(), title_trimmed.is_empty()) {
        (false, false) if tool_trimmed == title_trimmed => {
            if !args.is_null() {
                format!("{tool_name} {args}")
            } else {
                title_trimmed.to_string()
            }
        }
        (false, false) => format!("{tool_name}: {title}"),
        (false, true) if !args.is_null() => format!("{tool_name} {args}"),
        (false, true) => tool_name.to_string(),
        (true, false) => title.to_string(),
        (true, true) => "Permission requested".to_string(),
    }
}

pub(super) fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub(super) fn path_from_node_map(
    leaf_id: NodeId,
    nodes_by_id: &HashMap<NodeId, ConversationNode>,
) -> Vec<&ConversationNode> {
    let mut path = Vec::new();
    let mut cur = Some(leaf_id);
    let mut visited = HashSet::new();
    while let Some(nid) = cur {
        if !visited.insert(nid) {
            break;
        }
        let Some(node) = nodes_by_id.get(&nid) else {
            break;
        };
        path.push(node);
        cur = node.parent_id;
    }
    path.reverse();
    path
}

pub(super) fn extract_subagent_role(args: &Value, title: &str) -> String {
    args.get("Role")
        .or_else(|| args.get("role"))
        .or_else(|| args.get("description"))
        .or_else(|| args.get("name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| (!title.trim().is_empty()).then_some(title.trim()))
        .unwrap_or("Subagent")
        .to_string()
}

pub(super) fn extract_subagent_type(args: &Value) -> String {
    args.get("TypeName")
        .or_else(|| args.get("typeName"))
        .or_else(|| args.get("type_name"))
        .or_else(|| args.get("agent_type"))
        .or_else(|| args.get("subagent_type"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("agent")
        .to_string()
}

fn normalize_single_line(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn find_arg_string(raw_input: Option<&Value>, args: &Value, keys: &[&str]) -> Option<String> {
    let sources = [raw_input.filter(|v| !v.is_null()), Some(args)];
    for src in sources.into_iter().flatten() {
        for key in keys {
            if let Some(raw_val) = src.get(*key).and_then(Value::as_str) {
                let normalized_val = normalize_single_line(raw_val);
                if !normalized_val.is_empty() {
                    return Some(truncate_chars_with_ellipsis(&normalized_val, 80));
                }
            }
        }
    }
    None
}

#[cfg(test)]
pub(super) fn extract_tool_call_summary(
    tool_name: &str,
    title: &str,
    args: &Value,
) -> Option<String> {
    extract_tool_call_summary_with_raw_input(tool_name, title, None, args)
}

pub(super) fn extract_tool_call_summary_with_raw_input(
    tool_name: &str,
    title: &str,
    raw_input: Option<&Value>,
    args: &Value,
) -> Option<String> {
    const DESCRIPTION_KEYS: &[&str] = &["description", "Description"];
    const PRIMARY_ARG_KEYS: &[&str] = &[
        "CommandLine",
        "command",
        "cmd",
        "Path",
        "path",
        "file_path",
        "TargetFile",
        "SearchPath",
        "pattern",
        "Query",
        "query",
    ];

    if let Some(desc) = find_arg_string(raw_input, args, DESCRIPTION_KEYS) {
        return Some(desc);
    }

    let normalized_title = normalize_single_line(title);
    if !normalized_title.is_empty() && normalized_title != tool_name.trim() {
        return Some(truncate_chars_with_ellipsis(&normalized_title, 80));
    }

    find_arg_string(raw_input, args, PRIMARY_ARG_KEYS)
}

pub(super) fn acp_config_option_to_core(opt: &AcpConfigOption) -> AgentConfigOption {
    AgentConfigOption {
        id: opt.id.clone(),
        name: opt.name.clone(),
        category: opt.category.clone(),
        current_value: opt.current_value.clone(),
        options: opt
            .options
            .iter()
            .map(|c| AgentConfigChoice {
                value: c.value.clone(),
                name: c.name.clone(),
                description: c.description.clone(),
            })
            .collect(),
    }
}

pub(super) fn normalize_session_config_options(info: &AcpSessionInfo) -> Vec<AgentConfigOption> {
    let mut out: Vec<AgentConfigOption> = info
        .config_options
        .iter()
        .map(acp_config_option_to_core)
        .collect();

    let has_model = out
        .iter()
        .any(|o| o.id == "model" || o.category.as_deref() == Some("model"));
    if !has_model && !info.available_models.is_empty() {
        out.push(AgentConfigOption {
            id: "model".to_string(),
            name: "Model".to_string(),
            category: Some("model".to_string()),
            current_value: info
                .current_model_id
                .clone()
                .unwrap_or_else(|| info.available_models[0].model_id.clone()),
            options: info
                .available_models
                .iter()
                .map(|m| AgentConfigChoice {
                    value: m.model_id.clone(),
                    name: m.name.clone(),
                    description: m.description.clone(),
                })
                .collect(),
        });
    }

    let has_mode = out
        .iter()
        .any(|o| o.id == "mode" || o.category.as_deref() == Some("mode"));
    if !has_mode && !info.available_modes.is_empty() {
        out.push(AgentConfigOption {
            id: "mode".to_string(),
            name: "Mode".to_string(),
            category: Some("mode".to_string()),
            current_value: info
                .current_mode_id
                .clone()
                .unwrap_or_else(|| info.available_modes[0].id.clone()),
            options: info
                .available_modes
                .iter()
                .map(|m| AgentConfigChoice {
                    value: m.id.clone(),
                    name: m.name.clone(),
                    description: m.description.clone(),
                })
                .collect(),
        });
    }

    out
}

pub(super) fn is_model_option(opt: &AgentConfigOption) -> bool {
    opt.category.as_deref() == Some("model") || opt.id == "model"
}

pub(super) fn is_mode_option(opt: &AgentConfigOption) -> bool {
    opt.category.as_deref() == Some("mode") || opt.id == "mode"
}

pub(super) fn is_effort_key(key: &str) -> bool {
    matches!(
        key.trim().to_ascii_lowercase().as_str(),
        "thought_level" | "thinking" | "effort" | "reasoning" | "reasoning_effort"
    )
}

pub(super) fn is_effort_option(opt: &AgentConfigOption) -> bool {
    opt.category.as_deref().is_some_and(is_effort_key) || is_effort_key(&opt.id)
}

fn resolve_option_display_value(opt: &AgentConfigOption) -> Option<String> {
    let raw = opt.current_value.trim();
    if raw.is_empty() {
        return None;
    }
    if let Some(choice) = opt
        .options
        .iter()
        .find(|c| c.value == opt.current_value || c.value.trim() == raw)
    {
        let name = choice.name.trim();
        if !name.is_empty() {
            return Some(name.to_string());
        }
    }
    Some(opt.current_value.clone())
}

pub(super) fn extract_model_mode_effort_from_options(
    options: &[AgentConfigOption],
    fallback_model: Option<String>,
    fallback_mode: Option<String>,
    fallback_effort: Option<String>,
) -> (Option<String>, Option<String>, Option<String>) {
    let opt_model = options
        .iter()
        .find(|o| is_model_option(o))
        .and_then(resolve_option_display_value);
    let opt_mode = options
        .iter()
        .find(|o| is_mode_option(o))
        .and_then(resolve_option_display_value);
    let opt_effort = options
        .iter()
        .find(|o| is_effort_option(o))
        .and_then(resolve_option_display_value);
    (
        opt_model.or_else(|| fallback_model.filter(|v| !v.trim().is_empty())),
        opt_mode.or_else(|| fallback_mode.filter(|v| !v.trim().is_empty())),
        opt_effort.or_else(|| fallback_effort.filter(|v| !v.trim().is_empty())),
    )
}

pub(super) fn merge_updated_config_options(
    existing: &[AgentConfigOption],
    incoming: Vec<AgentConfigOption>,
    has_legacy_model: bool,
    has_legacy_mode: bool,
) -> (Vec<AgentConfigOption>, bool, bool) {
    let incoming_has_model = incoming.iter().any(is_model_option);
    let incoming_has_mode = incoming.iter().any(is_mode_option);

    let mut merged = existing.to_vec();
    for inc in incoming {
        let match_idx = merged
            .iter()
            .position(|o| !inc.id.is_empty() && o.id == inc.id)
            .or_else(|| {
                if has_legacy_model && is_model_option(&inc) {
                    merged.iter().position(|o| o.id == "model")
                } else if has_legacy_mode && is_mode_option(&inc) {
                    merged.iter().position(|o| o.id == "mode")
                } else {
                    None
                }
            });
        if let Some(idx) = match_idx {
            let slot = &mut merged[idx];
            if !inc.id.is_empty() {
                slot.id = inc.id;
            }
            if !inc.name.trim().is_empty() {
                slot.name = inc.name;
            }
            if inc.category.is_some() {
                slot.category = inc.category;
            }
            slot.current_value = inc.current_value;
            if !inc.options.is_empty() {
                slot.options = inc.options;
            }
        } else {
            merged.push(inc);
        }
    }

    (
        merged,
        has_legacy_model && !incoming_has_model,
        has_legacy_mode && !incoming_has_mode,
    )
}

pub(super) fn is_unsupported_method_error(err: &AgentDriverError) -> bool {
    if matches!(err, AgentDriverError::Unsupported(_)) {
        return true;
    }
    let msg = err.to_string().to_ascii_lowercase();
    msg.contains("-32601")
        || msg.contains("method not found")
        || msg.contains("not supported")
        || msg.contains("unsupported")
        || msg.contains("unimplemented")
        || msg.contains("unknown method")
}

pub(super) fn format_driver_failure(
    prefix: &str,
    err: &dyn std::fmt::Display,
    driver: &dyn AgentDriver,
) -> String {
    const MAX_STDERR_LINES: usize = 3;
    const MAX_STDERR_CHARS: usize = 300;

    let err_str = err.to_string();
    let mut msg = format!("{prefix}: {err_str}");

    if let Some(status) = driver
        .exit_status()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    {
        if !err_str.contains(&status) {
            msg.push_str(&format!(" ({status})"));
        }
    }

    let stderr_lines = driver.recent_stderr();
    let tail: Vec<&str> = stderr_lines
        .iter()
        .map(|line| line.trim())
        .filter(|line| !line.is_empty())
        .rev()
        .take(MAX_STDERR_LINES)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    if !tail.is_empty() {
        let joined = tail.join(" | ");
        let snippet = if joined.chars().count() <= MAX_STDERR_CHARS {
            joined
        } else {
            let truncated: String = joined.chars().take(MAX_STDERR_CHARS).collect();
            format!("{truncated}...")
        };
        if !err_str.contains(&snippet) && !tail.iter().all(|line| err_str.contains(line)) {
            msg.push_str("; stderr: ");
            msg.push_str(&snippet);
        }
    }

    msg
}

pub(super) fn strip_base64_data_prefix(raw: &str) -> &str {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("data:") {
        if let Some((meta, payload)) = rest.split_once(',') {
            if meta.to_ascii_lowercase().contains(";base64") {
                return payload;
            }
        }
    }
    trimmed
}

pub(super) fn decode_base64(input: &str) -> Result<Vec<u8>, EngineError> {
    let cleaned: Vec<u8> = strip_base64_data_prefix(input)
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    if cleaned.is_empty() {
        return Err(EngineError::InvalidParams(
            "image attachment base64 payload must not be empty".to_string(),
        ));
    }

    let mut out = Vec::with_capacity((cleaned.len() / 4) * 3);
    let mut chunk_idx = 0usize;
    let mut buf = [0u8; 4];
    let mut pad = 0usize;

    for &b in &cleaned {
        if pad > 0 && b != b'=' {
            return Err(EngineError::InvalidParams(
                "invalid base64 padding in image attachment".to_string(),
            ));
        }
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => {
                pad += 1;
                0
            }
            _ => {
                return Err(EngineError::InvalidParams(
                    "invalid base64 character in image attachment".to_string(),
                ));
            }
        };
        buf[chunk_idx] = val;
        chunk_idx += 1;
        if chunk_idx == 4 {
            if pad > 2 {
                return Err(EngineError::InvalidParams(
                    "invalid base64 padding in image attachment".to_string(),
                ));
            }
            out.push((buf[0] << 2) | (buf[1] >> 4));
            if pad < 2 {
                out.push((buf[1] << 4) | (buf[2] >> 2));
            }
            if pad == 0 {
                out.push((buf[2] << 6) | buf[3]);
            }
            chunk_idx = 0;
            pad = 0;
        }
    }

    if chunk_idx == 1 {
        return Err(EngineError::InvalidParams(
            "truncated base64 payload in image attachment".to_string(),
        ));
    } else if chunk_idx == 2 {
        out.push((buf[0] << 2) | (buf[1] >> 4));
    } else if chunk_idx == 3 {
        out.push((buf[0] << 2) | (buf[1] >> 4));
        out.push((buf[1] << 4) | (buf[2] >> 2));
    }

    Ok(out)
}

pub(super) fn image_extension_for_mime(mime_type: &str) -> &str {
    let base = mime_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    match base.as_str() {
        "image/png" => "png",
        "image/jpeg" | "image/jpg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/svg+xml" => "svg",
        "image/bmp" => "bmp",
        "image/tiff" => "tiff",
        "image/avif" => "avif",
        _ => "png",
    }
}

pub(super) fn driver_err_to_engine(err: AgentDriverError) -> EngineError {
    match err {
        AgentDriverError::Terminated(msg) => EngineError::Transport(msg),
        AgentDriverError::Protocol(msg) => {
            if msg.contains("-32602") {
                EngineError::InvalidParams(msg)
            } else {
                EngineError::Protocol(msg)
            }
        }
        other => {
            let msg = other.to_string();
            if msg.contains("-32602") {
                EngineError::InvalidParams(msg)
            } else {
                EngineError::Transport(msg)
            }
        }
    }
}
