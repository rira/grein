use super::SettingsFormat;
use crate::error::{CoreError, Result};
use rusqlite::{params, Connection, ErrorCode, OpenFlags};
use std::path::{Path, PathBuf};

pub(super) type PrefsSnapshotRows = (Vec<(String, String, String)>, Vec<(String, String, String)>);

pub(super) fn wal_sidecar_path(path: &Path) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push("-wal");
    PathBuf::from(os)
}

fn encode_sqlite_uri_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let mut encoded = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '%' => encoded.push_str("%25"),
            '?' => encoded.push_str("%3F"),
            '#' => encoded.push_str("%23"),
            _ => encoded.push(ch),
        }
    }
    encoded
}

pub(super) fn is_readonly_or_cantopen(err: &rusqlite::Error) -> bool {
    matches!(
        err,
        rusqlite::Error::SqliteFailure(ffi_err, _)
            if matches!(ffi_err.code, ErrorCode::ReadOnly | ErrorCode::CannotOpen)
    )
}

pub(super) fn read_prefs_immutable(
    path: &Path,
    base_flags: OpenFlags,
) -> rusqlite::Result<PrefsSnapshotRows> {
    let uri = format!("file:{}?immutable=1", encode_sqlite_uri_path(path));
    read_prefs_from_path(&uri, base_flags | OpenFlags::SQLITE_OPEN_URI)
}

pub(super) fn read_prefs_from_path<P: AsRef<Path>>(
    path: P,
    flags: OpenFlags,
) -> rusqlite::Result<PrefsSnapshotRows> {
    let mut ro_conn = Connection::open_with_flags(path, flags)?;
    ro_conn.execute_batch("PRAGMA busy_timeout=5000;")?;
    let tx = ro_conn.transaction()?;
    let prefs_exists: i64 = tx.query_row(
        "SELECT count(*) FROM sqlite_master WHERE type='table' AND name='preferences'",
        [],
        |row| row.get(0),
    )?;
    let mut collected = Vec::new();
    if prefs_exists > 0 {
        let mut stmt = tx.prepare(
            "SELECT namespace, key, value FROM preferences ORDER BY namespace ASC, key ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?;
        for row in rows {
            collected.push(row?);
        }
    }
    let profiles_exists: i64 = tx.query_row(
        "SELECT count(*) FROM sqlite_master WHERE type='table' AND name='profiles'",
        [],
        |row| row.get(0),
    )?;
    let mut profiles = Vec::new();
    if profiles_exists > 0 {
        let mut stmt =
            tx.prepare("SELECT name, config_json, updated_at FROM profiles ORDER BY name ASC")?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?;
        for row in rows {
            profiles.push(row?);
        }
    }
    tx.commit()?;
    Ok((collected, profiles))
}

pub(super) fn detect_format(raw: &str, format: Option<SettingsFormat>) -> SettingsFormat {
    if let Some(fmt) = format {
        return fmt;
    }
    let trimmed = raw.trim_start_matches('\u{feff}').trim_start();
    if trimmed.starts_with('{') {
        SettingsFormat::Json
    } else {
        SettingsFormat::Toml
    }
}

pub(in crate::prefs) fn upsert_preference(
    conn: &Connection,
    namespace: &str,
    key: &str,
    value: &str,
) -> Result<()> {
    let updated_at = chrono::Utc::now().to_rfc3339();
    conn.execute(
        "INSERT INTO preferences (namespace, key, value, updated_at)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(namespace, key) DO UPDATE SET
            value = excluded.value,
            updated_at = excluded.updated_at",
        params![namespace, key, value, updated_at],
    )?;
    Ok(())
}

pub(super) fn list_distinct_namespaces(conn: &Connection) -> Result<Vec<String>> {
    let mut stmt = conn.prepare("SELECT DISTINCT namespace FROM preferences")?;
    let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
    let mut namespaces = Vec::new();
    for row in rows {
        namespaces.push(row?);
    }
    Ok(namespaces)
}

pub(super) fn normalize_keymap_profile_lossy(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("macos") {
        Some("macos".to_string())
    } else if trimmed.eq_ignore_ascii_case("linux") {
        Some("linux".to_string())
    } else {
        None
    }
}

pub fn normalize_tool_approval_policy_lossy(raw: &str) -> &'static str {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("ask") {
        "ask"
    } else if trimmed.eq_ignore_ascii_case("auto") {
        "auto"
    } else {
        "safe"
    }
}

pub fn validate_tool_approval_policy(policy: &str) -> Result<&'static str> {
    let trimmed = policy.trim();
    if trimmed.eq_ignore_ascii_case("safe") {
        Ok("safe")
    } else if trimmed.eq_ignore_ascii_case("ask") {
        Ok("ask")
    } else if trimmed.eq_ignore_ascii_case("auto") {
        Ok("auto")
    } else if trimmed.is_empty() {
        Err(CoreError::SyncError(
            "tool_approval_policy cannot be empty; expected 'safe', 'ask', or 'auto'".to_string(),
        ))
    } else {
        Err(CoreError::SyncError(format!(
            "invalid tool_approval_policy '{trimmed}'; expected 'safe', 'ask', or 'auto'"
        )))
    }
}

pub(super) fn validate_mouse_capture(raw: &str) -> Result<&'static str> {
    let trimmed = raw.trim();
    match super::parse_bool_lossy(trimmed) {
        Some(true) => Ok("true"),
        Some(false) => Ok("false"),
        None if trimmed.is_empty() => Err(CoreError::SyncError(
            "mouse_capture cannot be empty; expected 'true' or 'false'".to_string(),
        )),
        None => Err(CoreError::SyncError(format!(
            "invalid mouse_capture '{trimmed}'; expected 'true' or 'false'"
        ))),
    }
}

pub(super) fn validate_keymap_profile(profile: Option<&str>) -> Result<Option<&'static str>> {
    match profile {
        None => Ok(None),
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.eq_ignore_ascii_case("auto") {
                Ok(None)
            } else if trimmed.eq_ignore_ascii_case("macos") {
                Ok(Some("macos"))
            } else if trimmed.eq_ignore_ascii_case("linux") {
                Ok(Some("linux"))
            } else if trimmed.is_empty() {
                Err(CoreError::SyncError(
                    "keymap_profile cannot be empty; expected 'macos', 'linux', or 'auto'"
                        .to_string(),
                ))
            } else {
                Err(CoreError::SyncError(format!(
                    "invalid keymap_profile '{trimmed}'; expected 'macos', 'linux', or 'auto'"
                )))
            }
        }
    }
}

pub(super) fn section_matches_filter(only_sections: Option<&[String]>, section: &str) -> bool {
    match only_sections {
        None => true,
        Some(secs) => secs.iter().any(|s| {
            let trimmed = s.trim();
            !trimmed.is_empty() && (trimmed == section || trimmed.eq_ignore_ascii_case(section))
        }),
    }
}
