use std::path::{Component, Path, PathBuf};

use rusqlite::{params, Connection, OptionalExtension};

use crate::error::{CoreError, Result};
use crate::paths::{expand_tilde, validate_worktree_root_dir, validate_worktree_root_for_repo};
use crate::prefs::helpers::{
    validate_keymap_profile, validate_mouse_capture, validate_tool_approval_policy,
};
use crate::prefs::policy::{
    PreferenceWriteAction, DEFAULT_PROFILE_KEY, KEYMAP_PROFILE_KEY, MOUSE_CAPTURE_KEY,
    TOOL_APPROVAL_POLICY_KEY, UI_NAMESPACE, WORKSPACE_NAMESPACE,
    WORKSPACE_WORKTREE_ROOTS_NAMESPACE, WORKTREE_ROOT_KEY,
};
use crate::profiles::{validate_profile_name, DEFAULT_PROFILE_NAME};

use super::helpers::upsert_preference;

fn validate_repo_root_pref_key(key: &str) -> Result<PathBuf> {
    if key.contains(['\0', '\r', '\n']) {
        return Err(CoreError::Validation(format!(
            "repository root key in '{WORKSPACE_WORKTREE_ROOTS_NAMESPACE}' cannot contain NUL or newline characters"
        )));
    }
    let trimmed = key.trim();
    if trimmed.is_empty()
        || trimmed.split(['/', '\\']).any(|seg| seg == "..")
        || Path::new(trimmed)
            .components()
            .any(|c| matches!(c, Component::ParentDir))
    {
        return Err(CoreError::Validation(format!(
            "invalid repository root key '{key}' in '{WORKSPACE_WORKTREE_ROOTS_NAMESPACE}'"
        )));
    }
    let expanded = expand_tilde(trimmed);
    if !expanded.is_absolute() {
        return Err(CoreError::Validation(format!(
            "repository root key '{key}' in '{WORKSPACE_WORKTREE_ROOTS_NAMESPACE}' must be an absolute path"
        )));
    }
    Ok(expanded)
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
            return Err(CoreError::Validation(format!(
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
                    Some(normalized) => Ok(PreferenceWriteAction::Upsert(normalized.to_string())),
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
                let normalized = validate_default_profile(conn, value)?;
                return Ok(PreferenceWriteAction::Upsert(normalized));
            }
            _ => {}
        }
    }
    if namespace == WORKSPACE_NAMESPACE && key == WORKTREE_ROOT_KEY {
        if value.contains(['\0', '\r', '\n']) {
            return Err(CoreError::Validation(
                "worktree root path cannot contain NUL or newline characters".to_string(),
            ));
        }
        let trimmed = value.trim();
        validate_worktree_root_dir(Path::new(trimmed))?;
        return Ok(PreferenceWriteAction::Upsert(trimmed.to_string()));
    }
    if namespace == WORKSPACE_WORKTREE_ROOTS_NAMESPACE {
        let repo_root = validate_repo_root_pref_key(key)?;
        if value.contains(['\0', '\r', '\n']) {
            return Err(CoreError::Validation(
                "worktree root path cannot contain NUL or newline characters".to_string(),
            ));
        }
        let trimmed = value.trim();
        validate_worktree_root_for_repo(Path::new(trimmed), &repo_root)?;
        return Ok(PreferenceWriteAction::Upsert(trimmed.to_string()));
    }
    Ok(PreferenceWriteAction::Upsert(value.to_string()))
}

pub(super) fn apply_write(
    conn: &Connection,
    namespace: &str,
    key: &str,
    value: &str,
) -> Result<PreferenceWriteAction> {
    let action = resolve_write(conn, namespace, key, value)?;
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
