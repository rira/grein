use crate::permissions::{PermissionDecision, ToolInvocationRequest};
use crate::session::{SessionId, ThreadId};
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, RwLock};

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolicyDecision {
    Allow,
    Deny,
    PromptUser,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PolicyError {
    ParseError(String),
}

impl std::fmt::Display for PolicyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ParseError(msg) => write!(f, "Policy parse error: {msg}"),
        }
    }
}

impl std::error::Error for PolicyError {}

#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct SecurityPolicy {
    allow_read_tools: bool,
    allowed_command_prefixes: Vec<String>,
    allow_commands: Vec<String>,
    deny_commands: Vec<String>,
    pub allow_tools: Vec<String>,
    pub deny_tools: Vec<String>,
    auto_allow_writes_in_worktrees: bool,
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

const DEFAULT_SAFE_COMMAND_PREFIXES: &[&str] = &[
    "ls",
    "cat",
    "head",
    "tail",
    "sed -n",
    "rg",
    "grep",
    "find",
    "wc",
    "pwd",
    "which",
    "echo",
    "git status",
    "git diff",
    "git log",
    "git show",
    "git branch",
    "git rev-parse",
    "cargo check",
    "cargo test",
    "nix flake check",
];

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
        let mut policy = Self::default();

        if let Some(global) = global_toml {
            let parsed = parse_toml_policy(global)?;
            policy.merge(parsed);
        }

        if let Some(local) = local_toml {
            let parsed = parse_toml_policy(local)?;
            policy.merge(parsed);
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
        if !item.trim().is_empty() && !target.contains(&item) {
            target.push(item);
        }
    }
}

fn merge_unique_ci(target: &mut Vec<String>, incoming: Vec<String>) {
    for item in incoming {
        let trimmed = item.trim();
        if trimmed.is_empty() {
            continue;
        }
        if !target.iter().any(|existing| existing.trim().eq_ignore_ascii_case(trimmed)) {
            target.push(trimmed.to_string());
        }
    }
}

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

fn parse_bool(key: &str, val: &str) -> Result<bool, PolicyError> {
    val.parse::<bool>()
        .map_err(|e| PolicyError::ParseError(format!("Invalid boolean for {key}: {e}")))
}

fn is_array_key(key: &str) -> bool {
    matches!(
        key,
        "allowed_command_prefixes"
            | "allow_commands"
            | "deny_commands"
            | "allow_tools"
            | "deny_tools"
    )
}

fn store_array(policy: &mut SecurityPolicy, key: &str, items: Vec<String>) {
    match key {
        "allowed_command_prefixes" => policy.allowed_command_prefixes.extend(items),
        "allow_commands" => policy.allow_commands.extend(items),
        "deny_commands" => policy.deny_commands.extend(items),
        "allow_tools" => policy.allow_tools.extend(items),
        "deny_tools" => policy.deny_tools.extend(items),
        _ => {}
    }
}

#[derive(Default)]
struct TomlQuoteState {
    in_double: bool,
    in_single: bool,
    escaped: bool,
}

impl TomlQuoteState {
    fn step_is_unquoted(&mut self, ch: char) -> bool {
        if self.in_double {
            if self.escaped {
                self.escaped = false;
            } else if ch == '\\' {
                self.escaped = true;
            } else if ch == '"' {
                self.in_double = false;
            }
            false
        } else if self.in_single {
            if ch == '\'' {
                self.in_single = false;
            }
            false
        } else {
            match ch {
                '"' => {
                    self.in_double = true;
                    false
                }
                '\'' => {
                    self.in_single = true;
                    false
                }
                _ => true,
            }
        }
    }
}

fn strip_toml_comment(line: &str) -> &str {
    let mut state = TomlQuoteState::default();
    for (idx, ch) in line.char_indices() {
        if state.step_is_unquoted(ch) && ch == '#' {
            return &line[..idx];
        }
    }
    line
}

fn contains_unquoted_closing_bracket(line: &str) -> bool {
    let mut state = TomlQuoteState::default();
    line.chars()
        .any(|ch| state.step_is_unquoted(ch) && ch == ']')
}

fn split_toml_array_elements(content: &str) -> Vec<&str> {
    let mut state = TomlQuoteState::default();
    let mut pieces = Vec::new();
    let mut start = 0;
    for (idx, ch) in content.char_indices() {
        if state.step_is_unquoted(ch) && ch == ',' {
            pieces.push(&content[start..idx]);
            start = idx + 1;
        }
    }
    pieces.push(&content[start..]);
    pieces
}

fn parse_toml_policy(content: &str) -> Result<SecurityPolicy, PolicyError> {
    let mut policy = SecurityPolicy::default();

    let mut inside_array: Option<String> = None;
    let mut array_buffer = String::new();

    for raw_line in content.lines() {
        let line = strip_toml_comment(raw_line).trim();
        if line.is_empty() {
            continue;
        }

        if let Some(key) = &inside_array {
            array_buffer.push(' ');
            array_buffer.push_str(line);
            if contains_unquoted_closing_bracket(line) {
                let items = parse_string_array(&array_buffer)?;
                store_array(&mut policy, key, items);
                inside_array = None;
                array_buffer.clear();
            }
            continue;
        }

        // Section headers: [permissions], [policy], [worktree] (keys are section-agnostic).
        if line.starts_with('[') && line.ends_with(']') && !line.contains('=') {
            continue;
        }

        if let Some((key, val)) = line.split_once('=') {
            let key = key.trim();
            let val = val.trim();

            match key {
                "allow_read_tools" | "auto_allow_read_tools" => {
                    if parse_bool(key, val)? {
                        policy.allow_read_tools = true;
                    }
                }
                "auto_allow_writes_in_worktrees" => {
                    if parse_bool(key, val)? {
                        policy.auto_allow_writes_in_worktrees = true;
                    }
                }
                "allow_all" => {
                    if parse_bool(key, val)? {
                        policy.allow_all = true;
                    }
                }
                k if is_array_key(k) => {
                    if val.starts_with('[') && val.ends_with(']') {
                        let items = parse_string_array(val)?;
                        store_array(&mut policy, k, items);
                    } else if val.starts_with('[') {
                        inside_array = Some(k.to_string());
                        array_buffer = val.to_string();
                    } else {
                        return Err(PolicyError::ParseError(format!(
                            "Expected array for {k}, got {val}"
                        )));
                    }
                }
                _ => {}
            }
        }
    }

    if let Some(key) = inside_array {
        return Err(PolicyError::ParseError(format!("Unclosed array for {key}")));
    }

    Ok(policy)
}

fn parse_string_array(raw: &str) -> Result<Vec<String>, PolicyError> {
    let trimmed = raw.trim();
    let content = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .ok_or_else(|| PolicyError::ParseError(format!("Malformed array: {raw}")))?;

    let mut items = Vec::new();
    for piece in split_toml_array_elements(content) {
        let piece = piece.trim();
        if piece.is_empty() {
            continue;
        }
        let stripped = piece
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .or_else(|| piece.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
            .ok_or_else(|| PolicyError::ParseError(format!("Malformed string element: {piece}")))?;
        items.push(stripped.to_string());
    }
    Ok(items)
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
        &mut self,
        session_id: &SessionId,
        thread_id: &ThreadId,
        request: &ToolInvocationRequest,
    ) -> PolicyDecision {
        self.evaluate_scoped_shared(session_id, thread_id, request)
    }

    pub fn record_decision(
        &mut self,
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
        {
            let mut guard = self.scoped.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(decision) = guard
                .session_permissions
                .get(&(session_id.clone(), req_key.clone()))
            {
                match decision {
                    PermissionDecision::AlwaysSession => return PolicyDecision::Allow,
                    PermissionDecision::Deny => return PolicyDecision::Deny,
                    _ => {}
                }
            }

            let thread_key = (session_id.clone(), thread_id.clone(), req_key);

            if let Some(decision) = guard.thread_permissions.get(&thread_key) {
                match decision {
                    PermissionDecision::AlwaysThread => return PolicyDecision::Allow,
                    PermissionDecision::Deny => return PolicyDecision::Deny,
                    _ => {}
                }
            }

            if guard.once_permissions.remove(&thread_key) {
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
            PermissionDecision::AlwaysThread => {
                guard
                    .thread_permissions
                    .insert((session_id.clone(), thread_id.clone(), req_key), decision);
            }
            PermissionDecision::AllowOnce => {
                guard
                    .once_permissions
                    .insert((session_id.clone(), thread_id.clone(), req_key));
            }
            PermissionDecision::Deny => {
                guard
                    .session_permissions
                    .insert((session_id.clone(), req_key), decision);
            }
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
    if request.is_command_tool() {
        if let Some(cmd) = request.command_line().map(str::trim) {
            if is_command_denied(policy.deny_commands(), cmd) {
                return true;
            }
        }
    }
    tool_matches_any(policy.deny_tools(), request)
}

fn evaluate_with_policy(
    policy: &SecurityPolicy,
    request: &ToolInvocationRequest,
) -> PolicyDecision {
    if is_denied_by_policy(policy, request) {
        return PolicyDecision::Deny;
    }

    if policy.allow_all {
        return PolicyDecision::Allow;
    }

    if tool_matches_any(policy.allow_tools(), request) {
        return PolicyDecision::Allow;
    }

    if policy.allow_read_tools() && request.is_read_tool() {
        return PolicyDecision::Allow;
    }

    if policy.auto_allow_writes_in_worktrees()
        && request.is_write_tool()
        && request.is_in_isolated_worktree()
    {
        return PolicyDecision::Allow;
    }

    if request.is_command_tool() {
        if let Some(cmd) = request.command_line().map(str::trim) {
            if is_command_allowed(policy, cmd) {
                return PolicyDecision::Allow;
            }
        }
    }

    PolicyDecision::PromptUser
}

fn tool_matches_any(patterns: &[String], request: &ToolInvocationRequest) -> bool {
    patterns.iter().any(|pattern| {
        wildcard_matches_ci(pattern, request.tool_name())
            || request
                .claude_tool_name()
                .is_some_and(|cn| wildcard_matches_ci(pattern, cn))
    })
}

fn wildcard_matches_ci(pattern: &str, candidate: &str) -> bool {
    let pattern = pattern.trim();
    let candidate = candidate.trim();
    if pattern.is_empty() || candidate.is_empty() {
        return false;
    }
    let pat: Vec<char> = pattern.chars().map(|c| c.to_ascii_lowercase()).collect();
    let txt: Vec<char> = candidate.chars().map(|c| c.to_ascii_lowercase()).collect();

    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star_pi, mut star_ti) = (None::<usize>, 0usize);

    while ti < txt.len() {
        if pi < pat.len() && pat[pi] == txt[ti] {
            pi += 1;
            ti += 1;
        } else if pi < pat.len() && pat[pi] == '*' {
            star_pi = Some(pi);
            star_ti = ti;
            pi += 1;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }

    while pi < pat.len() && pat[pi] == '*' {
        pi += 1;
    }
    pi == pat.len()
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

fn extract_base_command(cmd: &str) -> String {
    let mut parts = cmd.split_whitespace();
    let Some(first) = parts.next() else {
        return String::new();
    };
    let first_lower = first.to_ascii_lowercase();
    const SUBCOMMAND_TOOLS: &[&str] = &[
        "git",
        "cargo",
        "nix",
        "docker",
        "kubectl",
        "npm",
        "pnpm",
        "yarn",
        "gh",
        "rustup",
        "systemctl",
    ];
    if SUBCOMMAND_TOOLS.contains(&first_lower.as_str()) {
        if let Some(second) = parts.next() {
            if !second.starts_with('-') {
                return format!("{first_lower} {}", second.to_ascii_lowercase());
            }
        }
    }
    first_lower
}

fn request_key(request: &ToolInvocationRequest) -> String {
    let tool = normalized_tool_name(request);
    if !request.is_command_tool() {
        return tool;
    }
    let Some(cmd) = request
        .command_line()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return tool;
    };
    if has_forbidden_shell_operator(cmd)
        || split_top_level_pipes(cmd).is_none_or(|segments| segments.len() != 1)
    {
        return format!("{tool}:{cmd}");
    }
    format!("{tool}:{}", extract_base_command(cmd))
}

fn has_forbidden_shell_operator(cmd: &str) -> bool {
    cmd.contains("&&")
        || cmd.contains("||")
        || cmd.contains([';', '&', '>', '<', '`', '\n', '\r'])
        || cmd.contains("$(")
}

fn split_top_level_pipes(cmd: &str) -> Option<Vec<&str>> {
    let mut state = TomlQuoteState::default();
    let mut segments = Vec::new();
    let mut start = 0;

    for (idx, ch) in cmd.char_indices() {
        if state.step_is_unquoted(ch) && ch == '|' {
            let seg = cmd[start..idx].trim();
            if seg.is_empty() {
                return None;
            }
            segments.push(seg);
            start = idx + 1;
        }
    }

    if state.in_single || state.in_double {
        return None;
    }

    let tail = cmd[start..].trim();
    if tail.is_empty() {
        return None;
    }
    segments.push(tail);
    Some(segments)
}

fn is_command_denied(deny_patterns: &[String], cmd: &str) -> bool {
    if deny_patterns
        .iter()
        .any(|pattern| command_matches(pattern, cmd))
    {
        return true;
    }
    if !has_forbidden_shell_operator(cmd) {
        if let Some(segments) = split_top_level_pipes(cmd) {
            if segments.len() > 1
                && segments.iter().any(|seg| {
                    deny_patterns
                        .iter()
                        .any(|pattern| command_matches(pattern, seg))
                })
            {
                return true;
            }
        }
    }
    false
}

fn is_command_allowed(policy: &SecurityPolicy, cmd: &str) -> bool {
    if has_forbidden_shell_operator(cmd) {
        return false;
    }
    let Some(segments) = split_top_level_pipes(cmd) else {
        return false;
    };
    segments
        .into_iter()
        .all(|seg| segment_is_allowed(policy, seg))
}

fn segment_is_allowed(policy: &SecurityPolicy, seg: &str) -> bool {
    policy
        .allow_commands()
        .iter()
        .chain(policy.allowed_command_prefixes().iter())
        .any(|pattern| command_matches(pattern, seg) && !is_unsafe_find_for_pattern(pattern, seg))
}

fn is_unsafe_find_for_pattern(pattern: &str, seg: &str) -> bool {
    if !command_matches("find", seg) || pattern.contains("-exec") || pattern.contains("-delete") {
        return false;
    }
    shell_words_unquoted(seg).into_iter().any(|tok| {
        matches!(
            tok.as_str(),
            "-exec" | "-execdir" | "-ok" | "-okdir" | "-delete"
        )
    })
}

fn shell_words_unquoted(input: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut in_word = false;
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;

    for ch in input.chars() {
        if escaped {
            current.push(ch);
            escaped = false;
            in_word = true;
            continue;
        }
        if in_single {
            if ch == '\'' {
                in_single = false;
            } else {
                current.push(ch);
            }
            in_word = true;
            continue;
        }
        if in_double {
            if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            } else {
                current.push(ch);
            }
            in_word = true;
            continue;
        }
        match ch {
            '\\' => {
                escaped = true;
                in_word = true;
            }
            '\'' => {
                in_single = true;
                in_word = true;
            }
            '"' => {
                in_double = true;
                in_word = true;
            }
            c if c.is_whitespace() => {
                if in_word {
                    words.push(std::mem::take(&mut current));
                    in_word = false;
                }
            }
            c => {
                current.push(c);
                in_word = true;
            }
        }
    }
    if in_word {
        words.push(current);
    }
    words
}

/// Matches a command against a pattern. A trailing `*` is a plain prefix glob;
/// otherwise the pattern must match exactly or on a whitespace word boundary.
fn command_matches(pattern: &str, cmd: &str) -> bool {
    let pattern = pattern.trim();
    if pattern.is_empty() {
        return false;
    }
    if let Some(prefix) = pattern.strip_suffix('*') {
        return cmd.starts_with(prefix);
    }
    match cmd.strip_prefix(pattern) {
        Some(rest) => rest.is_empty() || rest.starts_with(char::is_whitespace),
        None => false,
    }
}
