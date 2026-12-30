use crate::error::{CoreError, Result};

pub(super) const CHROME_NAMESPACE: &str = "chrome";
pub(super) const KEYBINDING_NAMESPACE: &str = "keybinding";
pub(super) const THEME_NAME_KEY: &str = "name";
pub(super) const UI_NAMESPACE: &str = "ui";
pub(super) const KEYMAP_PROFILE_KEY: &str = "keymap_profile";
pub(super) const BANG_INTERACTIVE_SHELL_KEY: &str = "bang_interactive_shell";
pub(super) const BANG_SHELL_RC_KEY: &str = "bang_shell_rc";
pub(super) const TOOL_APPROVAL_POLICY_KEY: &str = "tool_approval_policy";
pub(super) const MOUSE_CAPTURE_KEY: &str = "mouse_capture";
pub(super) const DEFAULT_PROFILE_KEY: &str = "default_profile";
pub const WORKSPACE_NAMESPACE: &str = "workspace";
pub const WORKTREE_ROOT_KEY: &str = "worktree_root";
pub const WORKSPACE_WORKTREE_ROOTS_NAMESPACE: &str = "workspace_worktree_roots";

pub fn validate_theme_color_override<'a>(
    token: &'a str,
    value: Option<&'a str>,
) -> Result<(&'a str, Option<&'a str>)> {
    let normalized_token = token.trim();
    if normalized_token.is_empty() {
        return Err(CoreError::Validation(
            "theme color override token cannot be empty".to_string(),
        ));
    }
    if normalized_token.eq_ignore_ascii_case(THEME_NAME_KEY) {
        return Err(CoreError::Validation(
            "theme color override token cannot be 'name'".to_string(),
        ));
    }
    let normalized_value = match value {
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Err(CoreError::Validation(format!(
                    "theme color override value for '{normalized_token}' cannot be empty"
                )));
            }
            Some(trimmed)
        }
        None => None,
    };
    Ok((normalized_token, normalized_value))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum PreferenceWriteAction {
    Upsert(String),
    Delete,
}

/// Centralized validation and normalization strategy for preference key writes.
pub(super) struct PreferencePolicyRegistry;

impl PreferencePolicyRegistry {
    pub(super) fn validate_namespace_and_key<'a>(
        namespace: &'a str,
        key: &'a str,
    ) -> Result<(&'a str, &'a str)> {
        let section = namespace.trim();
        if section.is_empty() {
            return Err(CoreError::Validation(
                "section name cannot be empty".to_string(),
            ));
        }
        let trimmed_key = key.trim();
        if trimmed_key.is_empty() {
            return Err(CoreError::Validation(format!(
                "key cannot be empty in section '{section}'"
            )));
        }
        if section == WORKSPACE_WORKTREE_ROOTS_NAMESPACE && key.contains(['\0', '\r', '\n']) {
            return Err(CoreError::Validation(format!(
                "repository root key in '{WORKSPACE_WORKTREE_ROOTS_NAMESPACE}' cannot contain NUL or newline characters"
            )));
        }
        Ok((section, trimmed_key))
    }
}
