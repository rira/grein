mod helpers;
mod policy_sql;
mod profiles;
mod trait_impl;
mod transfer;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use rusqlite::{params, Connection, OpenFlags, OptionalExtension, TransactionBehavior};

use crate::error::{CoreError, Result};
use crate::paths::{ensure_private_dir, non_empty_trimmed, resolve_config_base_from_env};

use self::helpers::{
    is_readonly_or_cantopen, read_prefs_from_path, read_prefs_immutable, upsert_preference,
};
use self::policy_sql::apply_write;
use super::helpers::{
    normalize_keymap_profile_lossy, normalize_tool_approval_policy_lossy, validate_keymap_profile,
    validate_tool_approval_policy,
};
use super::policy::{
    validate_theme_color_override, PreferencePolicyRegistry, BANG_INTERACTIVE_SHELL_KEY,
    BANG_SHELL_RC_KEY, CHROME_NAMESPACE, KEYBINDING_NAMESPACE, KEYMAP_PROFILE_KEY,
    MOUSE_CAPTURE_KEY, THEME_NAME_KEY, TOOL_APPROVAL_POLICY_KEY, UI_NAMESPACE,
};
use super::{parse_bool_lossy, ChromeVisibilityPrefs, THEME_NAMESPACE};

pub fn resolve_prefs_db_path_from_env(
    config_db: Option<&str>,
    xdg_config_home: Option<&str>,
    home: Option<&str>,
) -> Option<PathBuf> {
    if let Some(path) = non_empty_trimmed(config_db) {
        return Some(PathBuf::from(path));
    }
    resolve_config_base_from_env(None, xdg_config_home, home).map(|dir| dir.join("grein.db"))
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

#[derive(Debug)]
pub struct UserPrefsStore {
    conn: Mutex<rusqlite::Connection>,
    read_only: bool,
}

impl UserPrefsStore {
    fn init_connection(conn: Connection, enable_wal: bool, read_only: bool) -> Result<Self> {
        if enable_wal {
            conn.execute_batch(
                "PRAGMA busy_timeout=5000; PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;",
            )?;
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
            read_only,
        })
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only
    }

    pub(in crate::prefs) fn ensure_writable(&self) -> Result<()> {
        if self.read_only {
            return Err(CoreError::SyncError(
                "cannot mutate read-only preferences snapshot".to_string(),
            ));
        }
        Ok(())
    }

    pub(in crate::prefs) fn lock(&self) -> Result<MutexGuard<'_, Connection>> {
        self.conn
            .lock()
            .map_err(|_| CoreError::SyncError("preferences connection mutex poisoned".to_string()))
    }

    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                ensure_private_dir(parent).map_err(|e| {
                    CoreError::SyncError(format!(
                        "failed to create preferences directory '{}': {e}",
                        parent.display()
                    ))
                })?;
            }
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
            let file = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW)
                .open(path)
                .map_err(|e| {
                    CoreError::Storage(format!(
                        "failed to open preferences database '{}': {e}",
                        path.display()
                    ))
                })?;
            let meta = file.metadata().map_err(|e| {
                CoreError::Storage(format!(
                    "failed to stat preferences database '{}': {e}",
                    path.display()
                ))
            })?;
            if !meta.is_file() {
                return Err(CoreError::Storage(format!(
                    "preferences database path '{}' is not a regular file",
                    path.display()
                )));
            }
            if (meta.permissions().mode() & 0o777) != 0o600 {
                file.set_permissions(std::fs::Permissions::from_mode(0o600))
                    .map_err(|e| {
                        CoreError::Storage(format!(
                            "failed to set 0600 permissions on '{}': {e}",
                            path.display()
                        ))
                    })?;
            }
        }
        let conn = Connection::open(path)?;
        Self::init_connection(conn, true, false)
    }

    pub fn open_default() -> Result<Option<Self>> {
        match default_prefs_db_path() {
            Some(path) => Self::open(&path).map(Some),
            None => Ok(None),
        }
    }

    pub fn in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        Self::init_connection(conn, false, false)
    }

    fn in_memory_read_only() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        Self::init_connection(conn, false, true)
    }

    pub fn open_read_only_snapshot(path: &Path) -> Result<Self> {
        Self::open_snapshot_with_mode(path, true)
    }

    pub fn open_writable_in_memory_snapshot(path: &Path) -> Result<Self> {
        Self::open_snapshot_with_mode(path, false)
    }

    fn open_snapshot_with_mode(path: &Path, read_only: bool) -> Result<Self> {
        if !path.exists() {
            return if read_only {
                Self::in_memory_read_only()
            } else {
                Self::in_memory()
            };
        }

        let ro_flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let (entries, profiles) = match read_prefs_from_path(path, ro_flags) {
            Ok(rows) => rows,
            Err(err) if is_readonly_or_cantopen(&err) => read_prefs_immutable(path, ro_flags)?,
            Err(err) => return Err(err.into()),
        };

        let mut snapshot = if read_only {
            Self::in_memory_read_only()?
        } else {
            Self::in_memory()?
        };
        if !entries.is_empty() || !profiles.is_empty() {
            let mem_conn = snapshot.conn.get_mut().map_err(|_| {
                CoreError::SyncError("preferences connection mutex poisoned".to_string())
            })?;
            let tx = mem_conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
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
        self.ensure_writable()?;
        let (namespace, key) = PreferencePolicyRegistry::validate_namespace_and_key(namespace, key)?;
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        apply_write(&tx, namespace, key, value)?;
        tx.commit()?;
        Ok(())
    }

    pub fn delete(&self, namespace: &str, key: &str) -> Result<bool> {
        self.ensure_writable()?;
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
        self.ensure_writable()?;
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
        self.ensure_writable()?;
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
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

    pub fn mouse_capture(&self) -> Result<bool> {
        let raw = self.get(UI_NAMESPACE, MOUSE_CAPTURE_KEY)?;
        Ok(raw.as_deref().and_then(parse_bool_lossy).unwrap_or(true))
    }

    pub fn set_mouse_capture(&self, enabled: bool) -> Result<()> {
        self.set(
            UI_NAMESPACE,
            MOUSE_CAPTURE_KEY,
            if enabled { "true" } else { "false" },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[test]
    fn user_prefs_store_open_sets_wal_and_normal_synchronous() {
        let dir = std::env::temp_dir().join(format!("grein-prefs-sync-{}", Uuid::now_v7()));
        let path = dir.join("grein.db");
        let store = UserPrefsStore::open(&path).expect("open prefs store");
        let (journal_mode, sync_mode): (String, i64) = {
            let conn = store.lock().expect("lock prefs");
            let jm: String = conn
                .query_row("PRAGMA journal_mode;", [], |row| row.get(0))
                .expect("query journal_mode");
            let sm: i64 = conn
                .query_row("PRAGMA synchronous;", [], |row| row.get(0))
                .expect("query synchronous");
            (jm, sm)
        };
        drop(store);
        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(journal_mode.to_ascii_lowercase(), "wal");
        assert_eq!(sync_mode, 1, "expected PRAGMA synchronous = NORMAL (1)");
    }

    #[cfg(unix)]
    #[test]
    fn user_prefs_store_open_enforces_private_dir_and_0600_db_permissions() {
        use std::os::unix::fs::PermissionsExt;

        let dir = std::env::temp_dir().join(format!("grein-prefs-perms-{}", Uuid::now_v7()));
        std::fs::create_dir_all(&dir).expect("create test dir");
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755))
            .expect("chmod 0755 dir");
        let db_path = dir.join("grein.db");

        // Verify fresh creation sets 0700 on parent dir and 0600 on grein.db.
        let store = UserPrefsStore::open(&db_path).expect("open prefs store");
        drop(store);
        let dir_mode = std::fs::metadata(&dir).expect("dir meta").permissions().mode() & 0o777;
        let db_mode = std::fs::metadata(&db_path)
            .expect("db meta")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(dir_mode, 0o700);
        assert_eq!(db_mode, 0o600);

        // Verify reopening tightens a loose 0644 database file back to 0600.
        std::fs::set_permissions(&db_path, std::fs::Permissions::from_mode(0o644))
            .expect("chmod 0644 db");
        let reopened = UserPrefsStore::open(&db_path).expect("reopen prefs store");
        drop(reopened);
        let tightened_mode = std::fs::metadata(&db_path)
            .expect("db meta after reopen")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(tightened_mode, 0o600);

        // Verify symlinked database file is rejected.
        let target_db = dir.join("target.db");
        std::fs::write(&target_db, b"").expect("write target");
        let symlink_db = dir.join("link.db");
        std::os::unix::fs::symlink(&target_db, &symlink_db).expect("symlink db");
        assert!(UserPrefsStore::open(&symlink_db).is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
