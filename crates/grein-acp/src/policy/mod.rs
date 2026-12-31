mod command;
#[cfg(test)]
mod policy_toml_schema_test;
mod redir;
mod shell;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_bugscan;
#[cfg(test)]
mod tests_security;
mod toml;
mod wrappers;
mod wrappers_extra;

use crate::permissions::{PermissionDecision, ToolInvocationRequest};
use crate::session::{SessionId, ThreadId};
use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, RwLock};

use command::{
    extract_base_command, is_command_allowed, is_command_denied, wildcard_matches_ci,
    DEFAULT_SAFE_COMMAND_PREFIXES,
};
use shell::{has_forbidden_shell_operator, split_top_level_pipes};

/// Outbound port for decoding serialized policy configuration into a patch.
pub trait PolicyConfigDecoder: Send + Sync {
    fn decode(&self, content: &str) -> Result<SecurityPolicyPatch, PolicyError>;
}

/// Outbound policy port for evaluating and recording tool permission decisions.
pub trait PermissionPolicyPort: Send + Sync {
    fn evaluate(&self, request: &ToolInvocationRequest) -> PolicyDecision;

    fn evaluate_scoped(
        &self,
        session_id: &SessionId,
        thread_id: &ThreadId,
        request: &ToolInvocationRequest,
    ) -> PolicyDecision;

    fn record_decision(
        &self,
        session_id: &SessionId,
        thread_id: &ThreadId,
        request: &ToolInvocationRequest,
        decision: PermissionDecision,
    );

    fn set_policy(&self, _policy: SecurityPolicy) {}
}

#[must_use]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolicyDecision {
    Allow,
    Deny,
    PromptUser,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PolicyError {
    #[error("Policy parse error: {0}")]
    ParseError(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct SecurityPolicy {
    pub(super) allow_read_tools: bool,
    pub(super) allowed_command_prefixes: Vec<String>,
    pub(super) allow_commands: Vec<String>,
    pub(super) deny_commands: Vec<String>,
    pub allow_tools: Vec<String>,
    pub deny_tools: Vec<String>,
    pub(super) auto_allow_writes_in_worktrees: bool,
    #[serde(default)]
    pub allow_all: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct SecurityPolicyPatch {
    pub allow_read_tools: Option<bool>,
    pub auto_allow_writes_in_worktrees: Option<bool>,
    pub allow_all: Option<bool>,
    pub allow_tools: Vec<String>,
    pub deny_tools: Vec<String>,
    pub allow_commands: Vec<String>,
    pub deny_commands: Vec<String>,
    pub allowed_command_prefixes: Vec<String>,
}

impl SecurityPolicy {
    pub fn builder() -> SecurityPolicyBuilder {
        SecurityPolicyBuilder::default()
    }

    pub fn ask_all() -> Self {
        Self::default()
    }

    pub fn allow_all() -> Self {
        Self {
            allow_read_tools: true,
            auto_allow_writes_in_worktrees: true,
            allow_all: true,
            ..Self::default()
        }
    }

    pub fn default_safe() -> Self {
        Self {
            allow_read_tools: true,
            auto_allow_writes_in_worktrees: true,
            allow_all: false,
            allowed_command_prefixes: DEFAULT_SAFE_COMMAND_PREFIXES
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            allow_commands: Vec::new(),
            deny_commands: Vec::new(),
            allow_tools: Vec::new(),
            deny_tools: Vec::new(),
        }
    }

    pub fn allow_read_tools(&self) -> bool {
        self.allow_read_tools
    }

    pub fn allowed_command_prefixes(&self) -> &[String] {
        &self.allowed_command_prefixes
    }

    pub fn allow_commands(&self) -> &[String] {
        &self.allow_commands
    }

    pub fn deny_commands(&self) -> &[String] {
        &self.deny_commands
    }

    pub fn allow_tools(&self) -> &[String] {
        &self.allow_tools
    }

    pub fn deny_tools(&self) -> &[String] {
        &self.deny_tools
    }

    pub fn auto_allow_writes_in_worktrees(&self) -> bool {
        self.auto_allow_writes_in_worktrees
    }

    pub fn apply_patch(&self, patch: &SecurityPolicyPatch) -> Self {
        let mut next = self.clone();
        if let Some(v) = patch.allow_read_tools {
            next.allow_read_tools = v;
        }
        if let Some(v) = patch.auto_allow_writes_in_worktrees {
            next.auto_allow_writes_in_worktrees = v;
        }
        if let Some(v) = patch.allow_all {
            next.allow_all = v;
        }
        merge_unique_ci(&mut next.allow_tools, patch.allow_tools.clone());
        merge_unique_ci(&mut next.deny_tools, patch.deny_tools.clone());
        merge_unique(&mut next.allow_commands, patch.allow_commands.clone());
        merge_unique(&mut next.deny_commands, patch.deny_commands.clone());
        merge_unique(
            &mut next.allowed_command_prefixes,
            patch.allowed_command_prefixes.clone(),
        );
        next
    }

    pub fn from_toml_configs(
        global_toml: Option<&str>,
        local_toml: Option<&str>,
    ) -> Result<Self, PolicyError> {
        toml::from_toml_configs(global_toml, local_toml)
    }

    pub fn from_configs_with_decoder(
        decoder: &dyn PolicyConfigDecoder,
        global_config: Option<&str>,
        local_config: Option<&str>,
    ) -> Result<Self, PolicyError> {
        let mut policy = Self::default();

        if let Some(global) = global_config {
            let patch = decoder.decode(global)?;
            policy = policy.apply_patch(&patch);
        }

        if let Some(local) = local_config {
            let patch = decoder.decode(local)?;
            policy = policy.apply_patch(&patch);
        }

        Ok(policy)
    }

    pub fn merge(&mut self, other: Self) {
        if other.allow_read_tools {
            self.allow_read_tools = true;
        }
        if other.auto_allow_writes_in_worktrees {
            self.auto_allow_writes_in_worktrees = true;
        }
        if other.allow_all {
            self.allow_all = true;
        }
        merge_unique(
            &mut self.allowed_command_prefixes,
            other.allowed_command_prefixes,
        );
        merge_unique(&mut self.allow_commands, other.allow_commands);
        merge_unique(&mut self.deny_commands, other.deny_commands);
        merge_unique_ci(&mut self.allow_tools, other.allow_tools);
        merge_unique_ci(&mut self.deny_tools, other.deny_tools);
    }
}

fn merge_unique(target: &mut Vec<String>, incoming: Vec<String>) {
    for item in incoming {
        let trimmed = item.trim();
        if !trimmed.is_empty() && !target.iter().any(|existing| existing.trim() == trimmed) {
            target.push(trimmed.to_string());
        }
    }
}

fn merge_unique_ci(target: &mut Vec<String>, incoming: Vec<String>) {
    for item in incoming {
        let trimmed = item.trim();
        if trimmed.is_empty() {
            continue;
        }
        if !target
            .iter()
            .any(|existing| existing.trim().eq_ignore_ascii_case(trimmed))
        {
            target.push(trimmed.to_string());
        }
    }
}

#[must_use]
#[derive(Debug, Default)]
pub struct SecurityPolicyBuilder {
    allow_read_tools: bool,
    allowed_command_prefixes: Vec<String>,
    allow_commands: Vec<String>,
    deny_commands: Vec<String>,
    allow_tools: Vec<String>,
    deny_tools: Vec<String>,
    auto_allow_writes_in_worktrees: bool,
    allow_all: bool,
}

impl SecurityPolicyBuilder {
    pub fn allow_read_tools(mut self, allow: bool) -> Self {
        self.allow_read_tools = allow;
        self
    }

    pub fn allowed_command_prefixes(mut self, prefixes: Vec<String>) -> Self {
        self.allowed_command_prefixes = prefixes;
        self
    }

    pub fn allow_commands(mut self, commands: Vec<String>) -> Self {
        self.allow_commands = commands;
        self
    }

    pub fn deny_commands(mut self, commands: Vec<String>) -> Self {
        self.deny_commands = commands;
        self
    }

    pub fn allow_tools(mut self, tools: Vec<String>) -> Self {
        self.allow_tools = tools;
        self
    }

    pub fn deny_tools(mut self, tools: Vec<String>) -> Self {
        self.deny_tools = tools;
        self
    }

    pub fn auto_allow_writes_in_worktrees(mut self, allow: bool) -> Self {
        self.auto_allow_writes_in_worktrees = allow;
        self
    }

    pub fn allow_all(mut self, allow: bool) -> Self {
        self.allow_all = allow;
        self
    }

    pub fn build(self) -> SecurityPolicy {
        SecurityPolicy {
            allow_read_tools: self.allow_read_tools,
            allowed_command_prefixes: self.allowed_command_prefixes,
            allow_commands: self.allow_commands,
            deny_commands: self.deny_commands,
            allow_tools: self.allow_tools,
            deny_tools: self.deny_tools,
            auto_allow_writes_in_worktrees: self.auto_allow_writes_in_worktrees,
            allow_all: self.allow_all,
        }
    }
}

#[derive(Debug, Default)]
struct ScopedDecisions {
    session_permissions: HashMap<(SessionId, String), PermissionDecision>,
    thread_permissions: HashMap<(SessionId, ThreadId, String), PermissionDecision>,
    once_permissions: HashSet<(SessionId, ThreadId, String)>,
}

#[derive(Debug)]
pub struct PolicyGate {
    policy: RwLock<SecurityPolicy>,
    scoped: Mutex<ScopedDecisions>,
}

impl PolicyGate {
    pub fn new(policy: SecurityPolicy) -> Self {
        Self {
            policy: RwLock::new(policy),
            scoped: Mutex::new(ScopedDecisions::default()),
        }
    }

    pub fn set_policy(&self, policy: SecurityPolicy) {
        let mut guard = self.policy.write().unwrap_or_else(|p| p.into_inner());
        *guard = policy;
    }

    pub fn evaluate(&self, request: &ToolInvocationRequest) -> PolicyDecision {
        let policy = self.policy.read().unwrap_or_else(|p| p.into_inner());
        evaluate_with_policy(&policy, request)
    }

    pub fn evaluate_scoped(
        &self,
        session_id: &SessionId,
        thread_id: &ThreadId,
        request: &ToolInvocationRequest,
    ) -> PolicyDecision {
        self.evaluate_scoped_shared(session_id, thread_id, request)
    }

    pub fn record_decision(
        &self,
        session_id: &SessionId,
        thread_id: &ThreadId,
        request: &ToolInvocationRequest,
        decision: PermissionDecision,
    ) {
        self.record_decision_shared(session_id, thread_id, request, decision);
    }

    fn evaluate_scoped_shared(
        &self,
        session_id: &SessionId,
        thread_id: &ThreadId,
        request: &ToolInvocationRequest,
    ) -> PolicyDecision {
        {
            let policy = self.policy.read().unwrap_or_else(|p| p.into_inner());
            if is_denied_by_policy(&policy, request) {
                return PolicyDecision::Deny;
            }
        }

        let req_key = request_key(request);
        let once_key = exact_request_key(request);
        {
            let mut guard = self.scoped.lock().unwrap_or_else(|p| p.into_inner());
            let thread_key = (session_id.clone(), thread_id.clone(), req_key.clone());
            if let Some(PermissionDecision::DenyThread | PermissionDecision::Deny) =
                guard.thread_permissions.get(&thread_key)
            {
                return PolicyDecision::Deny;
            }

            if let Some(PermissionDecision::DenySession | PermissionDecision::Deny) = guard
                .session_permissions
                .get(&(session_id.clone(), req_key.clone()))
            {
                return PolicyDecision::Deny;
            }

            if let Some(PermissionDecision::AlwaysThread) =
                guard.thread_permissions.get(&thread_key)
            {
                return PolicyDecision::Allow;
            }

            if let Some(PermissionDecision::AlwaysSession) = guard
                .session_permissions
                .get(&(session_id.clone(), req_key))
            {
                return PolicyDecision::Allow;
            }

            let once_entry = (session_id.clone(), thread_id.clone(), once_key);
            if guard.once_permissions.remove(&once_entry) {
                return PolicyDecision::Allow;
            }
        }

        self.evaluate(request)
    }

    fn record_decision_shared(
        &self,
        session_id: &SessionId,
        thread_id: &ThreadId,
        request: &ToolInvocationRequest,
        decision: PermissionDecision,
    ) {
        let req_key = request_key(request);
        let mut guard = self.scoped.lock().unwrap_or_else(|p| p.into_inner());
        match decision {
            PermissionDecision::AlwaysSession => {
                guard
                    .session_permissions
                    .insert((session_id.clone(), req_key), decision);
            }
            PermissionDecision::DenySession => {
                guard.thread_permissions.retain(|(sid, _, key), existing| {
                    !(sid == session_id
                        && key == &req_key
                        && *existing == PermissionDecision::AlwaysThread)
                });
                guard
                    .session_permissions
                    .insert((session_id.clone(), req_key), decision);
            }
            PermissionDecision::AlwaysThread => {
                if matches!(
                    guard
                        .session_permissions
                        .get(&(session_id.clone(), req_key.clone())),
                    Some(PermissionDecision::DenySession | PermissionDecision::Deny)
                ) {
                    return;
                }
                guard
                    .thread_permissions
                    .insert((session_id.clone(), thread_id.clone(), req_key), decision);
            }
            PermissionDecision::DenyThread => {
                guard
                    .thread_permissions
                    .insert((session_id.clone(), thread_id.clone(), req_key), decision);
            }
            PermissionDecision::AllowOnce => {
                let once_key = exact_request_key(request);
                guard
                    .once_permissions
                    .insert((session_id.clone(), thread_id.clone(), once_key));
            }
            PermissionDecision::Deny => {}
        }
    }
}

impl PermissionPolicyPort for PolicyGate {
    fn evaluate(&self, request: &ToolInvocationRequest) -> PolicyDecision {
        PolicyGate::evaluate(self, request)
    }

    fn evaluate_scoped(
        &self,
        session_id: &SessionId,
        thread_id: &ThreadId,
        request: &ToolInvocationRequest,
    ) -> PolicyDecision {
        self.evaluate_scoped_shared(session_id, thread_id, request)
    }

    fn record_decision(
        &self,
        session_id: &SessionId,
        thread_id: &ThreadId,
        request: &ToolInvocationRequest,
        decision: PermissionDecision,
    ) {
        self.record_decision_shared(session_id, thread_id, request, decision);
    }

    fn set_policy(&self, policy: SecurityPolicy) {
        PolicyGate::set_policy(self, policy);
    }
}

fn is_denied_by_policy(policy: &SecurityPolicy, request: &ToolInvocationRequest) -> bool {
    let cmds = request.extracted_command_texts();
    if !cmds.is_empty() {
        if cmds
            .iter()
            .any(|cmd| is_command_denied(policy.deny_commands(), cmd, true))
        {
            return true;
        }
    } else if let Some(title) = request.title().map(str::trim).filter(|s| !s.is_empty()) {
        if is_command_denied(policy.deny_commands(), title, request.is_command_tool()) {
            return true;
        }
    }
    tool_matches_any(policy.deny_tools(), request)
}

trait PolicyRule: Send + Sync {
    fn evaluate(
        &self,
        policy: &SecurityPolicy,
        request: &ToolInvocationRequest,
    ) -> Option<PolicyDecision>;
}

struct ExplicitDenyRule;

impl PolicyRule for ExplicitDenyRule {
    fn evaluate(
        &self,
        policy: &SecurityPolicy,
        request: &ToolInvocationRequest,
    ) -> Option<PolicyDecision> {
        is_denied_by_policy(policy, request).then_some(PolicyDecision::Deny)
    }
}

struct AllowAllRule;

impl PolicyRule for AllowAllRule {
    fn evaluate(
        &self,
        policy: &SecurityPolicy,
        _request: &ToolInvocationRequest,
    ) -> Option<PolicyDecision> {
        policy.allow_all.then_some(PolicyDecision::Allow)
    }
}

struct ExplicitAllowToolRule;

impl PolicyRule for ExplicitAllowToolRule {
    fn evaluate(
        &self,
        policy: &SecurityPolicy,
        request: &ToolInvocationRequest,
    ) -> Option<PolicyDecision> {
        tool_matches_any(policy.allow_tools(), request).then_some(PolicyDecision::Allow)
    }
}

struct ReadToolRule;

impl PolicyRule for ReadToolRule {
    fn evaluate(
        &self,
        policy: &SecurityPolicy,
        request: &ToolInvocationRequest,
    ) -> Option<PolicyDecision> {
        (policy.allow_read_tools()
            && request.is_read_tool()
            && !request.is_command_tool()
            && !request.is_write_tool())
        .then_some(PolicyDecision::Allow)
    }
}

fn os_str_eq_ci(value: &std::ffi::OsStr, expected: &str) -> bool {
    value
        .to_str()
        .is_some_and(|s| s.eq_ignore_ascii_case(expected))
}

fn is_sensitive_worktree_target(path: &Path, canon_root: &Path) -> bool {
    let Ok(rel) = path.strip_prefix(canon_root) else {
        return true;
    };
    let parts: Vec<&std::ffi::OsStr> = rel.components().map(Component::as_os_str).collect();
    if parts.is_empty()
        || parts
            .iter()
            .any(|part| os_str_eq_ci(part, ".git") || os_str_eq_ci(part, ".grein"))
    {
        return true;
    }
    parts.windows(2).any(|w| {
        os_str_eq_ci(w[0], ".cargo")
            && (os_str_eq_ci(w[1], "config") || os_str_eq_ci(w[1], "config.toml"))
    })
}

fn resolve_target_path_strictly_inside(target: &str, worktree_root: &Path) -> bool {
    if target.is_empty()
        || target != target.trim()
        || target.contains('\0')
        || target == "~"
        || target.starts_with("~/")
        || target.starts_with("~\\")
    {
        return false;
    }
    let Ok(canon_root) = std::fs::canonicalize(worktree_root) else {
        return false;
    };
    if !canon_root.is_dir() {
        return false;
    }
    let target_path = Path::new(target);
    let joined = if target_path.is_absolute() {
        target_path.to_path_buf()
    } else {
        canon_root.join(target_path)
    };

    let mut normalized = PathBuf::new();
    let mut resolved = PathBuf::new();
    for comp in joined.components() {
        match comp {
            Component::Prefix(p) => {
                normalized.push(p.as_os_str());
                resolved.push(p.as_os_str());
            }
            Component::RootDir => {
                normalized.push(comp.as_os_str());
                resolved.push(comp.as_os_str());
            }
            Component::CurDir => {}
            Component::ParentDir => return false,
            Component::Normal(part) => {
                normalized.push(part);
                resolved.push(part);
                match std::fs::canonicalize(&resolved) {
                    Ok(canon) => resolved = canon,
                    Err(_) => {
                        if std::fs::symlink_metadata(&resolved)
                            .is_ok_and(|meta| meta.file_type().is_symlink())
                        {
                            return false;
                        }
                    }
                }
            }
        }
    }

    let normalized_root = if target_path.is_absolute()
        && !normalized.starts_with(&canon_root)
        && normalized.starts_with(worktree_root)
    {
        worktree_root
    } else {
        &canon_root
    };
    resolved != canon_root
        && resolved.starts_with(&canon_root)
        && !is_sensitive_worktree_target(&normalized, normalized_root)
        && !is_sensitive_worktree_target(&resolved, &canon_root)
}

struct WorktreeWriteRule;

impl PolicyRule for WorktreeWriteRule {
    fn evaluate(
        &self,
        policy: &SecurityPolicy,
        request: &ToolInvocationRequest,
    ) -> Option<PolicyDecision> {
        if !policy.auto_allow_writes_in_worktrees()
            || !request.is_write_tool()
            || !request.is_in_isolated_worktree()
        {
            return None;
        }
        let root = request.worktree_root()?;
        let target = request.unique_write_target()?;
        resolve_target_path_strictly_inside(target, root).then_some(PolicyDecision::Allow)
    }
}

struct CommandPrefixRule;

impl PolicyRule for CommandPrefixRule {
    fn evaluate(
        &self,
        policy: &SecurityPolicy,
        request: &ToolInvocationRequest,
    ) -> Option<PolicyDecision> {
        if !request.is_command_tool() {
            return None;
        }
        if request.extracted_command_texts().len() > 1 {
            return None;
        }
        let cmd = request.command_line().map(str::trim)?;
        is_command_allowed(policy, cmd).then_some(PolicyDecision::Allow)
    }
}

static POLICY_RULES: &[&dyn PolicyRule] = &[
    &ExplicitDenyRule,
    &AllowAllRule,
    &ExplicitAllowToolRule,
    &ReadToolRule,
    &WorktreeWriteRule,
    &CommandPrefixRule,
];

fn evaluate_with_policy(
    policy: &SecurityPolicy,
    request: &ToolInvocationRequest,
) -> PolicyDecision {
    POLICY_RULES
        .iter()
        .find_map(|rule| rule.evaluate(policy, request))
        .unwrap_or(PolicyDecision::PromptUser)
}

fn tool_matches_any(patterns: &[String], request: &ToolInvocationRequest) -> bool {
    patterns.iter().any(|pattern| {
        wildcard_matches_ci(pattern, request.tool_name())
            || request
                .claude_tool_name()
                .is_some_and(|cn| wildcard_matches_ci(pattern, cn))
    })
}

fn normalized_tool_name(request: &ToolInvocationRequest) -> String {
    let raw = request
        .claude_tool_name()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            let tn = request.tool_name().trim();
            (!tn.is_empty()).then_some(tn)
        })
        .or_else(|| request.kind().map(str::trim).filter(|s| !s.is_empty()))
        .unwrap_or("unknown");
    raw.to_ascii_lowercase()
}

fn request_key(request: &ToolInvocationRequest) -> String {
    let tool = normalized_tool_name(request);
    let cmds = request.extracted_command_texts();
    if cmds.len() > 1 {
        return serde_json::to_string(&(tool, "multi", &cmds)).unwrap_or_default();
    }
    let cmd_owned = cmds.into_iter().next().or_else(|| {
        request
            .is_command_tool()
            .then(|| {
                request
                    .title()
                    .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
                    .filter(|s| !s.is_empty())
            })
            .flatten()
    });
    let Some(cmd) = cmd_owned else {
        return serde_json::to_string(&(tool, "none", "")).unwrap_or_default();
    };
    let key_cmd = if has_forbidden_shell_operator(&cmd)
        || split_top_level_pipes(&cmd).is_none_or(|segments| segments.len() != 1)
    {
        cmd
    } else {
        extract_base_command(&cmd)
    };
    serde_json::to_string(&(tool, "single", key_cmd)).unwrap_or_default()
}

fn canonicalize_json(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::Object(map) => {
            let mut pairs: Vec<(&str, &serde_json::Value)> =
                map.iter().map(|(k, v)| (k.as_str(), v)).collect();
            pairs.sort_unstable_by_key(|(k, _)| *k);
            let entries: Vec<String> = pairs
                .into_iter()
                .map(|(k, v)| {
                    let k_json = serde_json::to_string(k).unwrap_or_default();
                    format!("{k_json}:{}", canonicalize_json(v))
                })
                .collect();
            format!("{{{}}}", entries.join(","))
        }
        serde_json::Value::Array(items) => {
            let entries: Vec<String> = items.iter().map(canonicalize_json).collect();
            format!("[{}]", entries.join(","))
        }
        other => serde_json::to_string(other).unwrap_or_default(),
    }
}

fn exact_request_key(request: &ToolInvocationRequest) -> String {
    let tool = normalized_tool_name(request);
    let params = canonicalize_json(request.parameters());
    let title = request
        .title()
        .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|s| !s.is_empty())
        .unwrap_or_default();
    let cmds: Vec<String> = request
        .extracted_command_texts()
        .into_iter()
        .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|s| !s.is_empty())
        .collect();
    serde_json::to_string(&(tool, cmds, title, params)).unwrap_or_default()
}
