use super::profiles::DEFAULT_PROFILE_KEY;
use super::{
    codec_for, parse_bool_lossy, ChromeVisibilityPrefs, ImportReport, SectionPatch, SettingsFormat,
    SettingsPatch, SettingsSnapshot, SETTINGS_VERSION, THEME_NAMESPACE,
};
use crate::error::{CoreError, Result};
use crate::paths::non_empty_trimmed;
use crate::port::outbound::PreferenceRepository;
use crate::profiles::{ProfileConfig, ProfileSummary};
use rusqlite::{params, Connection, ErrorCode, OpenFlags, OptionalExtension};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

const CHROME_NAMESPACE: &str = "chrome";
const KEYBINDING_NAMESPACE: &str = "keybinding";
const THEME_NAME_KEY: &str = "name";
pub(super) const UI_NAMESPACE: &str = "ui";
const KEYMAP_PROFILE_KEY: &str = "keymap_profile";
const BANG_INTERACTIVE_SHELL_KEY: &str = "bang_interactive_shell";
const BANG_SHELL_RC_KEY: &str = "bang_shell_rc";
const TOOL_APPROVAL_POLICY_KEY: &str = "tool_approval_policy";

pub fn resolve_prefs_db_path_from_env(
    config_db: Option<&str>,
    xdg_config_home: Option<&str>,
    home: Option<&str>,
) -> Option<PathBuf> {
    if let Some(path) = non_empty_trimmed(config_db) {
        return Some(PathBuf::from(path));
    }
    if let Some(xdg) = non_empty_trimmed(xdg_config_home) {
        return Some(PathBuf::from(xdg).join("grein").join("grein.db"));
    }
    if let Some(home) = non_empty_trimmed(home) {
        return Some(
            PathBuf::from(home)
                .join(".config")
                .join("grein")
                .join("grein.db"),
        );
    }
    None
}

pub fn default_prefs_db_path() -> Option<PathBuf> {
    let config_db = std::env::var("GREIN_CONFIG_DB").ok();
    let xdg_config_home = std::env::var("XDG_CONFIG_HOME").ok();
    let home = std::env::var("HOME").ok();
    resolve_prefs_db_path_from_env(
        config_db.as_deref(),
        xdg_config_home.as_deref(),
        home.as_deref(),
    )
}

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

#[derive(Debug)]
pub struct UserPrefsStore {
    conn: Mutex<rusqlite::Connection>,
}

impl UserPrefsStore {
    fn init_connection(conn: Connection, enable_wal: bool) -> Result<Self> {
        if enable_wal {
            conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA busy_timeout=5000;")?;
        } else {
            conn.execute_batch("PRAGMA busy_timeout=5000;")?;
        }
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS preferences (
                namespace TEXT NOT NULL,
                key TEXT NOT NULL,
                value TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                PRIMARY KEY (namespace, key)
            );
            CREATE TABLE IF NOT EXISTS profiles (
                name TEXT PRIMARY KEY,
                config_json TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );",
        )?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    pub(super) fn lock(&self) -> Result<MutexGuard<'_, Connection>> {
        self.conn
            .lock()
            .map_err(|_| CoreError::SyncError("preferences connection mutex poisoned".to_string()))
    }

    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|e| {
                    CoreError::SyncError(format!(
                        "failed to create preferences directory '{}': {e}",
                        parent.display()
                    ))
                })?;
            }
        }
        let conn = Connection::open(path)?;
        Self::init_connection(conn, true)
    }

    pub fn open_default() -> Result<Option<Self>> {
        match default_prefs_db_path() {
            Some(path) => Self::open(&path).map(Some),
            None => Ok(None),
        }
    }

    pub fn in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        Self::init_connection(conn, false)
    }

    pub fn open_read_only_snapshot(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Self::in_memory();
        }

        let ro_flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let has_nonempty_wal = wal_sidecar_path(path)
            .metadata()
            .map(|m| m.len() > 0)
            .unwrap_or(false);

        let (entries, profiles) = if !has_nonempty_wal {
            read_prefs_immutable(path, ro_flags)?
        } else {
            match read_prefs_from_path(path, ro_flags) {
                Ok(entries) => entries,
                Err(err) if is_readonly_or_cantopen(&err) => {
                    read_prefs_immutable(path, ro_flags)?
                }
                Err(err) => return Err(err.into()),
            }
        };

        let snapshot = Self::in_memory()?;
        if !entries.is_empty() || !profiles.is_empty() {
            let mut mem_conn = snapshot.lock()?;
            let tx = mem_conn.transaction()?;
            for (namespace, key, value) in entries {
                upsert_preference(&tx, &namespace, &key, &value)?;
            }
            for (name, config_json, updated_at) in profiles {
                tx.execute(
                    "INSERT INTO profiles (name, config_json, updated_at)
                     VALUES (?1, ?2, ?3)
                     ON CONFLICT(name) DO UPDATE SET
                        config_json = excluded.config_json,
                        updated_at = excluded.updated_at",
                    params![name, config_json, updated_at],
                )?;
            }
            tx.commit()?;
        }
        Ok(snapshot)
    }

    pub fn open_read_only(path: &Path) -> Result<Self> {
        Self::open_read_only_snapshot(path)
    }

    pub fn get(&self, namespace: &str, key: &str) -> Result<Option<String>> {
        let conn = self.lock()?;
        let value = conn
            .query_row(
                "SELECT value FROM preferences WHERE namespace = ?1 AND key = ?2",
                params![namespace, key],
                |row| row.get(0),
            )
            .optional()?;
        Ok(value)
    }

    pub fn set(&self, namespace: &str, key: &str, value: &str) -> Result<()> {
        let conn = self.lock()?;
        upsert_preference(&conn, namespace, key, value)
    }

    pub fn delete(&self, namespace: &str, key: &str) -> Result<bool> {
        let conn = self.lock()?;
        let affected = conn.execute(
            "DELETE FROM preferences WHERE namespace = ?1 AND key = ?2",
            params![namespace, key],
        )?;
        Ok(affected > 0)
    }

    pub fn list_namespace(&self, namespace: &str) -> Result<BTreeMap<String, String>> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare("SELECT key, value FROM preferences WHERE namespace = ?1 ORDER BY key ASC")?;
        let rows = stmt.query_map(params![namespace], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        let mut entries = BTreeMap::new();
        for row in rows {
            let (key, value) = row?;
            entries.insert(key, value);
        }
        Ok(entries)
    }

    fn clear_namespace(&self, namespace: &str) -> Result<usize> {
        let conn = self.lock()?;
        let affected = conn.execute(
            "DELETE FROM preferences WHERE namespace = ?1",
            params![namespace],
        )?;
        Ok(affected)
    }

    pub fn keybindings(&self) -> Result<BTreeMap<String, String>> {
        self.list_namespace(KEYBINDING_NAMESPACE)
    }

    pub fn set_keybinding(&self, action: &str, binding: &str) -> Result<()> {
        self.set(KEYBINDING_NAMESPACE, action, binding)
    }

    pub fn remove_keybinding(&self, action: &str) -> Result<bool> {
        self.delete(KEYBINDING_NAMESPACE, action)
    }

    pub fn clear_keybindings(&self) -> Result<usize> {
        self.clear_namespace(KEYBINDING_NAMESPACE)
    }

    pub fn theme(&self) -> Result<Option<String>> {
        self.get(THEME_NAMESPACE, THEME_NAME_KEY)
    }

    pub fn set_theme(&self, name: &str) -> Result<()> {
        self.set(THEME_NAMESPACE, THEME_NAME_KEY, name)
    }

    pub fn theme_prefs(&self) -> Result<BTreeMap<String, String>> {
        self.list_namespace(THEME_NAMESPACE)
    }

    pub fn set_theme_pref(&self, key: &str, value: &str) -> Result<()> {
        self.set(THEME_NAMESPACE, key, value)
    }

    pub fn set_theme_color_override(&self, token: &str, value: Option<&str>) -> Result<()> {
        let (normalized_token, normalized_value) = validate_theme_color_override(token, value)?;
        match normalized_value {
            Some(trimmed_value) => self.set(THEME_NAMESPACE, normalized_token, trimmed_value),
            None => {
                let _ = self.delete(THEME_NAMESPACE, normalized_token)?;
                Ok(())
            }
        }
    }

    pub fn clear_theme_prefs(&self) -> Result<usize> {
        self.clear_namespace(THEME_NAMESPACE)
    }

    pub fn ui_prefs(&self) -> Result<BTreeMap<String, String>> {
        self.list_namespace(UI_NAMESPACE)
    }

    pub fn set_ui_pref(&self, key: &str, value: &str) -> Result<()> {
        if key.trim() == TOOL_APPROVAL_POLICY_KEY {
            return self.set_tool_approval_policy(value);
        }
        if key.trim() == DEFAULT_PROFILE_KEY {
            return self.set_default_profile(value);
        }
        self.set(UI_NAMESPACE, key, value)
    }

    pub fn clear_ui_prefs(&self) -> Result<usize> {
        self.clear_namespace(UI_NAMESPACE)
    }

    pub fn chrome_visibility(&self) -> Result<ChromeVisibilityPrefs> {
        let entries = self.list_namespace(CHROME_NAMESPACE)?;
        Ok(ChromeVisibilityPrefs::from_entries(&entries))
    }

    pub fn set_chrome_visibility(&self, prefs: &ChromeVisibilityPrefs) -> Result<()> {
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        for (key, value) in prefs.to_entries() {
            upsert_preference(&tx, CHROME_NAMESPACE, &key, &value)?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn clear_chrome_visibility(&self) -> Result<usize> {
        self.clear_namespace(CHROME_NAMESPACE)
    }

    pub fn keymap_profile(&self) -> Result<Option<String>> {
        let raw = self.get(UI_NAMESPACE, KEYMAP_PROFILE_KEY)?;
        Ok(raw.as_deref().and_then(normalize_keymap_profile_lossy))
    }

    pub fn set_keymap_profile(&self, profile: Option<&str>) -> Result<()> {
        match validate_keymap_profile(profile)? {
            Some(normalized) => self.set(UI_NAMESPACE, KEYMAP_PROFILE_KEY, normalized),
            None => {
                let _ = self.delete(UI_NAMESPACE, KEYMAP_PROFILE_KEY)?;
                Ok(())
            }
        }
    }

    pub fn bang_interactive_shell(&self) -> Result<bool> {
        let raw = self.get(UI_NAMESPACE, BANG_INTERACTIVE_SHELL_KEY)?;
        Ok(raw.as_deref().and_then(parse_bool_lossy).unwrap_or(false))
    }

    pub fn set_bang_interactive_shell(&self, interactive: bool) -> Result<()> {
        self.set(
            UI_NAMESPACE,
            BANG_INTERACTIVE_SHELL_KEY,
            if interactive { "true" } else { "false" },
        )
    }

    pub fn bang_shell_rc(&self) -> Result<Option<String>> {
        let raw = self.get(UI_NAMESPACE, BANG_SHELL_RC_KEY)?;
        Ok(non_empty_trimmed(raw.as_deref()).map(str::to_string))
    }

    pub fn set_bang_shell_rc(&self, rc_path: Option<&str>) -> Result<()> {
        match non_empty_trimmed(rc_path) {
            Some(trimmed) => self.set(UI_NAMESPACE, BANG_SHELL_RC_KEY, trimmed),
            None => {
                let _ = self.delete(UI_NAMESPACE, BANG_SHELL_RC_KEY)?;
                Ok(())
            }
        }
    }

    pub fn tool_approval_policy(&self) -> Result<String> {
        let raw = self.get(UI_NAMESPACE, TOOL_APPROVAL_POLICY_KEY)?;
        Ok(raw
            .as_deref()
            .map(normalize_tool_approval_policy_lossy)
            .unwrap_or("safe")
            .to_string())
    }

    pub fn set_tool_approval_policy(&self, policy: &str) -> Result<()> {
        let normalized = validate_tool_approval_policy(policy)?;
        self.set(UI_NAMESPACE, TOOL_APPROVAL_POLICY_KEY, normalized)
    }

    pub fn export_snapshot(&self, only_sections: Option<&[String]>) -> Result<SettingsSnapshot> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT namespace, key, value FROM preferences ORDER BY namespace ASC, key ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?;
        let mut preferences: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
        for row in rows {
            let (namespace, key, value) = row?;
            if !section_matches_filter(only_sections, &namespace) {
                continue;
            }
            preferences.entry(namespace).or_default().insert(key, value);
        }
        Ok(SettingsSnapshot {
            version: SETTINGS_VERSION,
            preferences,
        })
    }

    pub fn export_string(
        &self,
        format: SettingsFormat,
        only_sections: Option<&[String]>,
    ) -> Result<String> {
        let snapshot = self.export_snapshot(only_sections)?;
        codec_for(format).encode(&snapshot)
    }

    pub fn format_single_section(
        section: &str,
        entries: &BTreeMap<String, String>,
        format: SettingsFormat,
    ) -> Result<String> {
        codec_for(format).encode_section(section, entries)
    }

    pub fn parse_settings_patch(
        raw: &str,
        format: Option<SettingsFormat>,
    ) -> Result<SettingsPatch> {
        let cleaned = raw.trim_start_matches('\u{feff}');
        codec_for(detect_format(cleaned, format)).decode(cleaned)
    }

    pub fn parse_theme_patch(raw: &str, format: Option<SettingsFormat>) -> Result<SettingsPatch> {
        let cleaned = raw.trim_start_matches('\u{feff}');
        codec_for(detect_format(cleaned, format)).decode_theme(cleaned)
    }

    pub fn import_patch(
        &self,
        patch: &SettingsPatch,
        only_sections: Option<&[String]>,
        replace_all: bool,
    ) -> Result<ImportReport> {
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;

        if replace_all {
            match only_sections {
                Some(secs) => {
                    for ns in list_distinct_namespaces(&tx)? {
                        if section_matches_filter(Some(secs), &ns) {
                            tx.execute(
                                "DELETE FROM preferences WHERE namespace = ?1",
                                params![ns],
                            )?;
                        }
                    }
                }
                None => {
                    tx.execute("DELETE FROM preferences", [])?;
                }
            }
        }

        let mut report = ImportReport::default();
        for (section, sec_patch) in &patch.preferences {
            if !section_matches_filter(only_sections, section) {
                continue;
            }
            if section.trim().is_empty() {
                return Err(CoreError::SyncError(
                    "section name cannot be empty".to_string(),
                ));
            }
            match sec_patch {
                SectionPatch::ResetToDefault => {
                    tx.execute(
                        "DELETE FROM preferences WHERE namespace = ?1",
                        params![section],
                    )?;
                    report.reset_sections += 1;
                }
                SectionPatch::Entries(entries) => {
                    for (key, opt_val) in entries {
                        if key.trim().is_empty() {
                            return Err(CoreError::SyncError(format!(
                                "key cannot be empty in section '{section}'"
                            )));
                        }
                        match opt_val {
                            None => {
                                tx.execute(
                                    "DELETE FROM preferences WHERE namespace = ?1 AND key = ?2",
                                    params![section, key],
                                )?;
                                report.reset_keys += 1;
                            }
                            Some(value) => {
                                let stored_value = if section.trim() == UI_NAMESPACE
                                    && key.trim() == TOOL_APPROVAL_POLICY_KEY
                                {
                                    validate_tool_approval_policy(value)?
                                } else {
                                    value.as_str()
                                };
                                upsert_preference(&tx, section, key, stored_value)?;
                                report.updated += 1;
                            }
                        }
                    }
                }
            }
        }

        tx.commit()?;
        Ok(report)
    }

    pub fn import_str(
        &self,
        raw: &str,
        format: Option<SettingsFormat>,
        only_sections: Option<&[String]>,
        replace_all: bool,
    ) -> Result<ImportReport> {
        let patch = Self::parse_settings_patch(raw, format)?;
        self.import_patch(&patch, only_sections, replace_all)
    }

    pub fn import_theme_str(
        &self,
        raw: &str,
        format: Option<SettingsFormat>,
        replace_theme: bool,
    ) -> Result<ImportReport> {
        let patch = Self::parse_theme_patch(raw, format)?;
        self.import_patch(&patch, Some(&[THEME_NAMESPACE.to_string()]), replace_theme)
    }
}

impl PreferenceRepository for UserPrefsStore {
    fn get(&self, namespace: &str, key: &str) -> Result<Option<String>> {
        UserPrefsStore::get(self, namespace, key)
    }

    fn set(&self, namespace: &str, key: &str, value: &str) -> Result<()> {
        UserPrefsStore::set(self, namespace, key, value)
    }

    fn delete(&self, namespace: &str, key: &str) -> Result<bool> {
        UserPrefsStore::delete(self, namespace, key)
    }

    fn list_namespace(&self, namespace: &str) -> Result<BTreeMap<String, String>> {
        UserPrefsStore::list_namespace(self, namespace)
    }

    fn keybindings(&self) -> Result<BTreeMap<String, String>> {
        UserPrefsStore::keybindings(self)
    }

    fn set_keybinding(&self, action: &str, binding: &str) -> Result<()> {
        UserPrefsStore::set_keybinding(self, action, binding)
    }

    fn remove_keybinding(&self, action: &str) -> Result<bool> {
        UserPrefsStore::remove_keybinding(self, action)
    }

    fn clear_keybindings(&self) -> Result<usize> {
        UserPrefsStore::clear_keybindings(self)
    }

    fn theme(&self) -> Result<Option<String>> {
        UserPrefsStore::theme(self)
    }

    fn set_theme(&self, name: &str) -> Result<()> {
        UserPrefsStore::set_theme(self, name)
    }

    fn theme_prefs(&self) -> Result<BTreeMap<String, String>> {
        UserPrefsStore::theme_prefs(self)
    }

    fn set_theme_pref(&self, key: &str, value: &str) -> Result<()> {
        UserPrefsStore::set_theme_pref(self, key, value)
    }

    fn set_theme_color_override(&self, token: &str, value: Option<&str>) -> Result<()> {
        UserPrefsStore::set_theme_color_override(self, token, value)
    }

    fn clear_theme_prefs(&self) -> Result<usize> {
        UserPrefsStore::clear_theme_prefs(self)
    }

    fn ui_prefs(&self) -> Result<BTreeMap<String, String>> {
        UserPrefsStore::ui_prefs(self)
    }

    fn set_ui_pref(&self, key: &str, value: &str) -> Result<()> {
        UserPrefsStore::set_ui_pref(self, key, value)
    }

    fn clear_ui_prefs(&self) -> Result<usize> {
        UserPrefsStore::clear_ui_prefs(self)
    }

    fn chrome_visibility(&self) -> Result<ChromeVisibilityPrefs> {
        UserPrefsStore::chrome_visibility(self)
    }

    fn set_chrome_visibility(&self, prefs: &ChromeVisibilityPrefs) -> Result<()> {
        UserPrefsStore::set_chrome_visibility(self, prefs)
    }

    fn clear_chrome_visibility(&self) -> Result<usize> {
        UserPrefsStore::clear_chrome_visibility(self)
    }

    fn keymap_profile(&self) -> Result<Option<String>> {
        UserPrefsStore::keymap_profile(self)
    }

    fn set_keymap_profile(&self, profile: Option<&str>) -> Result<()> {
        UserPrefsStore::set_keymap_profile(self, profile)
    }

    fn bang_interactive_shell(&self) -> Result<bool> {
        UserPrefsStore::bang_interactive_shell(self)
    }

    fn set_bang_interactive_shell(&self, interactive: bool) -> Result<()> {
        UserPrefsStore::set_bang_interactive_shell(self, interactive)
    }

    fn bang_shell_rc(&self) -> Result<Option<String>> {
        UserPrefsStore::bang_shell_rc(self)
    }

    fn set_bang_shell_rc(&self, rc_path: Option<&str>) -> Result<()> {
        UserPrefsStore::set_bang_shell_rc(self, rc_path)
    }

    fn tool_approval_policy(&self) -> Result<String> {
        UserPrefsStore::tool_approval_policy(self)
    }

    fn set_tool_approval_policy(&self, policy: &str) -> Result<()> {
        UserPrefsStore::set_tool_approval_policy(self, policy)
    }

    fn list_profiles(&self) -> Result<Vec<ProfileConfig>> {
        UserPrefsStore::list_profiles(self)
    }

    fn list_profile_summaries(&self) -> Result<Vec<ProfileSummary>> {
        UserPrefsStore::list_profile_summaries(self)
    }

    fn get_profile(&self, name: &str) -> Result<Option<ProfileConfig>> {
        UserPrefsStore::get_profile(self, name)
    }

    fn upsert_profile(&self, profile: &ProfileConfig) -> Result<()> {
        UserPrefsStore::upsert_profile(self, profile)
    }

    fn delete_profile(&self, name: &str) -> Result<bool> {
        UserPrefsStore::delete_profile(self, name)
    }

    fn default_profile(&self) -> Result<String> {
        UserPrefsStore::default_profile(self)
    }

    fn set_default_profile(&self, name: &str) -> Result<()> {
        UserPrefsStore::set_default_profile(self, name)
    }

    fn export_snapshot(&self, only_sections: Option<&[String]>) -> Result<SettingsSnapshot> {
        UserPrefsStore::export_snapshot(self, only_sections)
    }

    fn export_string(
        &self,
        format: SettingsFormat,
        only_sections: Option<&[String]>,
    ) -> Result<String> {
        UserPrefsStore::export_string(self, format, only_sections)
    }

    fn import_patch(
        &self,
        patch: &SettingsPatch,
        only_sections: Option<&[String]>,
        replace_all: bool,
    ) -> Result<ImportReport> {
        UserPrefsStore::import_patch(self, patch, only_sections, replace_all)
    }

    fn import_str(
        &self,
        raw: &str,
        format: Option<SettingsFormat>,
        only_sections: Option<&[String]>,
        replace_all: bool,
    ) -> Result<ImportReport> {
        UserPrefsStore::import_str(self, raw, format, only_sections, replace_all)
    }

    fn import_theme_str(
        &self,
        raw: &str,
        format: Option<SettingsFormat>,
        replace_theme: bool,
    ) -> Result<ImportReport> {
        UserPrefsStore::import_theme_str(self, raw, format, replace_theme)
    }
}

fn wal_sidecar_path(path: &Path) -> PathBuf {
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

fn is_readonly_or_cantopen(err: &rusqlite::Error) -> bool {
    matches!(
        err,
        rusqlite::Error::SqliteFailure(ffi_err, _)
            if matches!(ffi_err.code, ErrorCode::ReadOnly | ErrorCode::CannotOpen)
    )
}

type PrefsSnapshotRows = (Vec<(String, String, String)>, Vec<(String, String, String)>);

fn read_prefs_immutable(path: &Path, base_flags: OpenFlags) -> rusqlite::Result<PrefsSnapshotRows> {
    let uri = format!("file:{}?immutable=1", encode_sqlite_uri_path(path));
    read_prefs_from_path(&uri, base_flags | OpenFlags::SQLITE_OPEN_URI)
}

fn read_prefs_from_path<P: AsRef<Path>>(
    path: P,
    flags: OpenFlags,
) -> rusqlite::Result<PrefsSnapshotRows> {
    let ro_conn = Connection::open_with_flags(path, flags)?;
    ro_conn.execute_batch("PRAGMA busy_timeout=5000;")?;
    let prefs_exists: i64 = ro_conn.query_row(
        "SELECT count(*) FROM sqlite_master WHERE type='table' AND name='preferences'",
        [],
        |row| row.get(0),
    )?;
    let mut collected = Vec::new();
    if prefs_exists > 0 {
        let mut stmt = ro_conn.prepare(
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
    let profiles_exists: i64 = ro_conn.query_row(
        "SELECT count(*) FROM sqlite_master WHERE type='table' AND name='profiles'",
        [],
        |row| row.get(0),
    )?;
    let mut profiles = Vec::new();
    if profiles_exists > 0 {
        let mut stmt =
            ro_conn.prepare("SELECT name, config_json, updated_at FROM profiles ORDER BY name ASC")?;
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
    Ok((collected, profiles))
}

fn detect_format(raw: &str, format: Option<SettingsFormat>) -> SettingsFormat {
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

pub(super) fn upsert_preference(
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

fn list_distinct_namespaces(conn: &Connection) -> Result<Vec<String>> {
    let mut stmt = conn.prepare("SELECT DISTINCT namespace FROM preferences")?;
    let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
    let mut namespaces = Vec::new();
    for row in rows {
        namespaces.push(row?);
    }
    Ok(namespaces)
}

fn normalize_keymap_profile_lossy(raw: &str) -> Option<String> {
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

fn validate_keymap_profile(profile: Option<&str>) -> Result<Option<&'static str>> {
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

fn section_matches_filter(only_sections: Option<&[String]>, section: &str) -> bool {
    match only_sections {
        None => true,
        Some(secs) => secs.iter().any(|s| {
            let trimmed = s.trim();
            !trimmed.is_empty() && (trimmed == section || trimmed.eq_ignore_ascii_case(section))
        }),
    }
}
