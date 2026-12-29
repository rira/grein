use std::path::{Path, PathBuf};

use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PermissionDecision {
    AllowOnce,
    Deny,
    AlwaysThread,
    AlwaysSession,
    DenyThread,
    DenySession,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolInvocationRequest {
    tool_name: String,
    parameters: Value,
    in_isolated_worktree: bool,
    worktree_root: Option<PathBuf>,
    pub kind: Option<String>,
    pub claude_tool_name: Option<String>,
    pub title: Option<String>,
}

const READ_KINDS: &[&str] = &["read", "search"];
const READ_TOOL_ALIASES: &[&str] = &[
    "read_file",
    "read",
    "list_files",
    "list_dir",
    "search",
    "view_file",
    "grep_search",
    "find_by_name",
    "glob",
    "grep",
    "ls",
];

const WRITE_KINDS: &[&str] = &["edit", "write"];
const WRITE_TOOL_ALIASES: &[&str] = &[
    "write_file",
    "edit_file",
    "delete_file",
    "create_file",
    "write",
    "edit",
    "multiedit",
    "multi_edit",
    "notebookedit",
    "notebook_edit",
    "apply_patch",
    "write_to_file",
    "replace_file_content",
    "multi_replace_file_content",
];

const COMMAND_KINDS: &[&str] = &["execute"];
const COMMAND_TOOL_ALIASES: &[&str] = &["run_command", "bash", "execute", "shell", "terminal"];
const COMMAND_PARAM_KEYS: &[&str] = &[
    "CommandLine",
    "command",
    "cmd",
    "script",
    "shell_command",
    "code",
];

const WRITE_SINGLE_PATH_KEYS: &[&str] = &[
    "path",
    "file_path",
    "filepath",
    "targetfile",
    "target_file",
    "notebook_path",
    "notebookpath",
    "destination",
    "dest",
    "target",
    "file",
    "filename",
];

const WRITE_MULTI_TARGET_KEYS: &[&str] = &[
    "patch",
    "edits",
    "changes",
    "files",
    "paths",
    "targets",
    "operations",
];

fn matches_any_ci(value: &str, candidates: &[&str]) -> bool {
    let trimmed = value.trim();
    !trimmed.is_empty() && candidates.iter().any(|c| trimmed.eq_ignore_ascii_case(c))
}

impl ToolInvocationRequest {
    pub fn new(tool_name: impl Into<String>, parameters: Value) -> Self {
        Self {
            tool_name: tool_name.into(),
            parameters,
            in_isolated_worktree: false,
            worktree_root: None,
            kind: None,
            claude_tool_name: None,
            title: None,
        }
    }

    pub fn with_isolated_worktree(mut self, isolated: bool) -> Self {
        self.in_isolated_worktree = isolated;
        self
    }

    pub fn with_worktree_root(mut self, root: impl Into<PathBuf>) -> Self {
        self.worktree_root = Some(root.into());
        self
    }

    pub fn with_kind(mut self, kind: impl Into<String>) -> Self {
        let kind = kind.into();
        self.kind = (!kind.trim().is_empty()).then_some(kind);
        self
    }

    pub fn with_claude_tool_name(mut self, claude_tool_name: impl Into<String>) -> Self {
        let name = claude_tool_name.into();
        self.claude_tool_name = (!name.trim().is_empty()).then_some(name);
        self
    }

    pub fn with_title(mut self, title: impl Into<String>) -> Self {
        let title = title.into();
        self.title = (!title.trim().is_empty()).then_some(title);
        self
    }

    pub fn is_in_isolated_worktree(&self) -> bool {
        self.in_isolated_worktree
    }

    pub fn worktree_root(&self) -> Option<&Path> {
        self.worktree_root.as_deref()
    }

    pub fn kind(&self) -> Option<&str> {
        self.kind.as_deref()
    }

    pub fn claude_tool_name(&self) -> Option<&str> {
        self.claude_tool_name.as_deref()
    }

    pub fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }

    fn name_matches_any(&self, aliases: &[&str]) -> bool {
        matches_any_ci(&self.tool_name, aliases)
            || self
                .claude_tool_name
                .as_deref()
                .is_some_and(|n| matches_any_ci(n, aliases))
    }

    fn kind_matches_any(&self, kinds: &[&str]) -> bool {
        self.kind
            .as_deref()
            .is_some_and(|k| matches_any_ci(k, kinds))
    }

    fn has_command_like_param(&self) -> bool {
        COMMAND_PARAM_KEYS
            .iter()
            .any(|key| match self.parameters.get(*key) {
                Some(Value::String(s)) => !s.trim().is_empty(),
                Some(Value::Array(arr)) => !arr.is_empty(),
                _ => false,
            })
    }

    fn is_mcp_tool(&self) -> bool {
        let is_mcp = |s: &str| {
            s.trim()
                .get(..5)
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case("mcp__"))
        };
        is_mcp(&self.tool_name) || self.claude_tool_name.as_deref().is_some_and(is_mcp)
    }

    pub fn is_read_tool(&self) -> bool {
        if self.is_mcp_tool()
            || self.name_matches_any(COMMAND_TOOL_ALIASES)
            || self.name_matches_any(WRITE_TOOL_ALIASES)
            || self.kind_matches_any(COMMAND_KINDS)
            || self.kind_matches_any(WRITE_KINDS)
            || self.has_command_like_param()
        {
            return false;
        }
        self.name_matches_any(READ_TOOL_ALIASES) || self.kind_matches_any(READ_KINDS)
    }

    pub fn is_write_tool(&self) -> bool {
        if self.is_mcp_tool()
            || self.name_matches_any(COMMAND_TOOL_ALIASES)
            || self.kind_matches_any(COMMAND_KINDS)
            || self.has_command_like_param()
        {
            return false;
        }
        self.name_matches_any(WRITE_TOOL_ALIASES) || self.kind_matches_any(WRITE_KINDS)
    }

    pub fn is_write_or_edit_tool(&self) -> bool {
        self.is_write_tool()
    }

    pub fn is_command_tool(&self) -> bool {
        self.name_matches_any(COMMAND_TOOL_ALIASES) || self.kind_matches_any(COMMAND_KINDS)
    }

    pub fn tool_name(&self) -> &str {
        &self.tool_name
    }

    pub fn parameters(&self) -> &Value {
        &self.parameters
    }

    pub(crate) fn extracted_command_texts(&self) -> Vec<String> {
        let mut commands = Vec::new();
        for key in COMMAND_PARAM_KEYS {
            match self.parameters.get(*key) {
                Some(Value::String(s)) => {
                    let trimmed = s.trim();
                    if !trimmed.is_empty() {
                        commands.push(trimmed.to_string());
                    }
                }
                Some(Value::Array(arr)) => {
                    let parts: Vec<&str> = arr.iter().filter_map(Value::as_str).collect();
                    if !parts.is_empty() {
                        let joined = parts
                            .into_iter()
                            .map(|arg| shell_words::quote(arg))
                            .collect::<Vec<_>>()
                            .join(" ");
                        if !joined.trim().is_empty() {
                            commands.push(joined);
                        }
                    }
                }
                _ => {}
            }
        }
        commands
    }

    pub fn command_line(&self) -> Option<&str> {
        self.parameters
            .get("CommandLine")
            .or_else(|| self.parameters.get("command"))
            .or_else(|| self.parameters.get("cmd"))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
    }

    pub fn command_line_for_deny(&self) -> Option<&str> {
        self.command_line().or_else(|| {
            self.title
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
    }

    pub fn path(&self) -> Option<&str> {
        self.parameters
            .get("Path")
            .or_else(|| self.parameters.get("path"))
            .or_else(|| self.parameters.get("file_path"))
            .or_else(|| self.parameters.get("filePath"))
            .and_then(Value::as_str)
    }

    pub(crate) fn unique_write_target(&self) -> Option<&str> {
        let map = self.parameters.as_object()?;
        let mut target: Option<&str> = None;
        for (key, val) in map {
            if WRITE_MULTI_TARGET_KEYS
                .iter()
                .any(|k| key.eq_ignore_ascii_case(k))
            {
                if !val.is_null() {
                    return None;
                }
                continue;
            }
            if WRITE_SINGLE_PATH_KEYS
                .iter()
                .any(|k| key.eq_ignore_ascii_case(k))
            {
                if val.is_null() {
                    continue;
                }
                let s = val.as_str()?;
                match target {
                    Some(existing) if existing != s => return None,
                    None => target = Some(s),
                    _ => {}
                }
            }
        }
        target
    }
}
