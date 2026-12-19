use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use grein_acp::{AcpPermissionOption, AgentDriverFactory};
use grein_core::model::{AuthorRole, ConversationNode, NodeId, Thread, ThreadKind};
pub use grein_core::port::dto::{
    AgentConfigChoice, AgentConfigOption, AgentMetaEntry, AgentProviderInfo,
    EngineControlEvent as EngineEvent, EnqueueTurnResult, ImageAttachment,
    PermissionDecisionPayload, PermissionDecisionScope, ProviderQuotaBucket, ProviderQuotaGroup,
    ProviderQuotaSnapshot, QueuedTurnSummary, RemovedQueuedTurn, SessionSnapshot,
    ShellCommandResult, ThreadQueueSnapshot, ThreadSummary, TranscriptEntry, TurnDispatchResult,
};
use serde::de::DeserializeOwned;
use serde_json::Value;

use super::ports::ProviderQuotaPort;

use crate::discovery::{claude_acp_args, discover_acp_agents, AcpAgentKind};
use crate::subagent_watch::SubagentObserverPort;

mod acp_helpers;
#[allow(unused_imports)]
pub(super) use acp_helpers::*;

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
    pub quota_provider: Option<Arc<dyn ProviderQuotaPort>>,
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

pub(crate) fn parse_typed_id<T: DeserializeOwned>(raw: &str) -> Option<T> {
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
