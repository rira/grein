use rusqlite::{params, Connection, OptionalExtension};

use crate::error::{CoreError, Result};
use crate::profiles::{validate_profile_name, DEFAULT_PROFILE_NAME};

use super::helpers::{
    upsert_preference, validate_keymap_profile, validate_mouse_capture,
    validate_tool_approval_policy,
};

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

pub fn validate_theme_color_override<'a>(
    token: &'a str,
    value: Option<&'a str>,
) -> Result<(&'a str, Option<&'a str>)> {
    let normalized_token = token.trim();
    if normalized_token.is_empty() {
        return Err(CoreError::SyncError(
            "theme color override token cannot be empty".to_string(),
        ));
    }
    if normalized_token.eq_ignore_ascii_case(THEME_NAME_KEY) {
        return Err(CoreError::SyncError(
            "theme color override token cannot be 'name'".to_string(),
        ));
    }
    let normalized_value = match value {
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Err(CoreError::SyncError(format!(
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
            return Err(CoreError::SyncError(
                "section name cannot be empty".to_string(),
            ));
        }
        let key = key.trim();
        if key.is_empty() {
            return Err(CoreError::SyncError(format!(
                "key cannot be empty in section '{section}'"
            )));
        }
        Ok((section, key))
    }

    pub(super) fn validate_default_profile(conn: &Connection, value: &str) -> Result<String> {
        let normalized = validate_profile_name(value)?;
        if normalized != DEFAULT_PROFILE_NAME {
            let exists: Option<i64> = conn
                .query_row(
                    "SELECT 1 FROM profiles WHERE name = ?1",
                    params![normalized],
                    |row| row.get(0),
                )
                .optional()?;
            if exists.is_none() {
                return Err(CoreError::SyncError(format!(
                    "cannot set default profile to unknown profile '{normalized}'"
                )));
            }
        }
        Ok(normalized)
    }

    pub(super) fn resolve_write(
        conn: &Connection,
        namespace: &str,
        key: &str,
        value: &str,
    ) -> Result<PreferenceWriteAction> {
        if namespace == UI_NAMESPACE {
            match key {
                KEYMAP_PROFILE_KEY => {
                    return match validate_keymap_profile(Some(value))? {
                        Some(normalized) => {
                            Ok(PreferenceWriteAction::Upsert(normalized.to_string()))
                        }
                        None => Ok(PreferenceWriteAction::Delete),
                    };
                }
                TOOL_APPROVAL_POLICY_KEY => {
                    let normalized = validate_tool_approval_policy(value)?;
                    return Ok(PreferenceWriteAction::Upsert(normalized.to_string()));
                }
                MOUSE_CAPTURE_KEY => {
                    let normalized = validate_mouse_capture(value)?;
                    return Ok(PreferenceWriteAction::Upsert(normalized.to_string()));
                }
                DEFAULT_PROFILE_KEY => {
                    let normalized = Self::validate_default_profile(conn, value)?;
                    return Ok(PreferenceWriteAction::Upsert(normalized));
                }
                _ => {}
            }
        }
        Ok(PreferenceWriteAction::Upsert(value.to_string()))
    }

    pub(super) fn apply_write(
        conn: &Connection,
        namespace: &str,
        key: &str,
        value: &str,
    ) -> Result<PreferenceWriteAction> {
        let action = Self::resolve_write(conn, namespace, key, value)?;
        match &action {
            PreferenceWriteAction::Upsert(normalized) => {
                upsert_preference(conn, namespace, key, normalized)?;
            }
            PreferenceWriteAction::Delete => {
                conn.execute(
                    "DELETE FROM preferences WHERE namespace = ?1 AND key = ?2",
                    params![namespace, key],
                )?;
            }
        }
        Ok(action)
    }
}
