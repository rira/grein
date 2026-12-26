use rusqlite::{params, Connection, OptionalExtension};

use crate::error::{CoreError, Result};
use crate::prefs::helpers::{
    validate_keymap_profile, validate_mouse_capture, validate_tool_approval_policy,
};
use crate::prefs::policy::{
    PreferenceWriteAction, DEFAULT_PROFILE_KEY, KEYMAP_PROFILE_KEY, MOUSE_CAPTURE_KEY,
    TOOL_APPROVAL_POLICY_KEY, UI_NAMESPACE,
};
use crate::profiles::{validate_profile_name, DEFAULT_PROFILE_NAME};

use super::helpers::upsert_preference;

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
