mod helpers;
mod policy_sql;
mod profiles;
mod trait_impl;
mod transfer;
mod workspace;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use rusqlite::{params, Connection, OpenFlags, OptionalExtension, TransactionBehavior};

use crate::error::{CoreError, Result};
use crate::paths::{
    ensure_private_dir, has_explicit_final_dir_segment, non_empty_trimmed,
    resolve_config_base_from_env,
};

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
        let ends_with_sep_or_empty = {
            #[cfg(unix)]
            {
                use std::os::unix::ffi::OsStrExt;
                let bytes = path.as_os_str().as_bytes();
                matches!(bytes.last(), Some(b'/') | Some(b'\\') | None)
            }
            #[cfg(not(unix))]
            {
                let s = path.to_string_lossy();
                s.is_empty() || s.ends_with(['/', '\\'])
            }
        };
        if ends_with_sep_or_empty
            || !matches!(
                path.components().next_back(),
                Some(std::path::Component::Normal(_))
            )
            || !has_explicit_final_dir_segment(path)
        {
            return Err(CoreError::Storage(
                "prefs database path must include a private parent directory".to_string(),
            ));
        }
        let raw_parent_explicit = {
            #[cfg(unix)]
            {
                use std::os::unix::ffi::OsStrExt;
                let bytes = path.as_os_str().as_bytes();
                bytes
                    .iter()
                    .rposition(|&b| b == b'/' || b == b'\\')
                    .is_some_and(|idx| {
                        has_explicit_final_dir_segment(Path::new(std::ffi::OsStr::from_bytes(
                            &bytes[..idx],
                        )))
                    })
            }
            #[cfg(not(unix))]
            {
                let s = path.to_string_lossy();
                s.rfind(['/', '\\'])
                    .is_some_and(|idx| has_explicit_final_dir_segment(Path::new(&s[..idx])))
            }
        };
        let Some(parent_dir) = path.parent().filter(|p| {
            raw_parent_explicit
                && has_explicit_final_dir_segment(p)
                && matches!(
                    p.components().next_back(),
                    Some(std::path::Component::Normal(_))
                )
        }) else {
            return Err(CoreError::Storage(
                "prefs database path must include a private parent directory".to_string(),
            ));
        };
        ensure_private_dir(parent_dir).map_err(|e| {
            CoreError::SyncError(format!(
                "failed to create preferences directory '{}': {e}",
                parent_dir.display()
            ))
        })?;
        #[cfg(unix)]
        {
            let expected_uid = crate::paths::current_effective_uid();
            for suffix in ["-wal", "-shm", "-journal"] {
                let sidecar = sidecar_path(path, suffix);
                tighten_existing_sidecar(&sidecar, expected_uid)?;
            }
            ensure_private_db_file(path, expected_uid)?;
        }
        let open_path = match (parent_dir.canonicalize(), path.file_name()) {
            (Ok(dir), Some(name)) => dir.join(name),
            _ => path.to_path_buf(),
        };
        let open_flags = OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_NOFOLLOW;
        let conn = Connection::open_with_flags(&open_path, open_flags)?;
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
        let (namespace, key) =
            PreferencePolicyRegistry::validate_namespace_and_key(namespace, key)?;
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

#[cfg(unix)]
fn sidecar_path(base: &Path, suffix: &str) -> PathBuf {
    let mut os = base.as_os_str().to_os_string();
    os.push(suffix);
    PathBuf::from(os)
}

#[cfg(unix)]
fn check_metadata_owner_and_type(
    meta: &std::fs::Metadata,
    path: &Path,
    label: &str,
    expected_uid: u32,
) -> Result<()> {
    use std::os::unix::fs::MetadataExt;

    if meta.file_type().is_symlink() {
        return Err(CoreError::Storage(format!(
            "refusing symlink {label} '{}'",
            path.display()
        )));
    }
    if !meta.file_type().is_file() {
        return Err(CoreError::Storage(format!(
            "{label} path '{}' is not a regular file",
            path.display()
        )));
    }
    if meta.uid() != expected_uid {
        return Err(CoreError::Storage(format!(
            "{label} '{}' is owned by uid {}, expected {}",
            path.display(),
            meta.uid(),
            expected_uid
        )));
    }
    Ok(())
}

#[cfg(unix)]
fn verify_and_tighten_file(
    file: &std::fs::File,
    path: &Path,
    label: &str,
    expected_uid: u32,
) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let meta = file.metadata().map_err(|e| {
        CoreError::Storage(format!("failed to stat {label} '{}': {e}", path.display()))
    })?;
    check_metadata_owner_and_type(&meta, path, label, expected_uid)?;
    if (meta.permissions().mode() & 0o777) != 0o600 {
        file.set_permissions(std::fs::Permissions::from_mode(0o600))
            .map_err(|e| {
                CoreError::Storage(format!(
                    "failed to set 0600 permissions on '{}': {e}",
                    path.display()
                ))
            })?;
    }
    Ok(())
}

#[cfg(unix)]
fn tighten_existing_file(path: &Path, label: &str, expected_uid: u32) -> Result<bool> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(err) => {
            return Err(CoreError::Storage(format!(
                "failed to stat {label} '{}': {err}",
                path.display()
            )));
        }
    };
    check_metadata_owner_and_type(&meta, path, label, expected_uid)?;
    if (meta.permissions().mode() & 0o777) == 0o600 {
        return Ok(true);
    }
    let file = match std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(err) => {
            return Err(CoreError::Storage(format!(
                "failed to open {label} '{}': {err}",
                path.display()
            )));
        }
    };
    verify_and_tighten_file(&file, path, label, expected_uid)?;
    Ok(true)
}

#[cfg(unix)]
fn ensure_private_db_file(path: &Path, expected_uid: u32) -> Result<()> {
    use std::os::unix::fs::OpenOptionsExt;

    if tighten_existing_file(path, "preferences database", expected_uid)? {
        return Ok(());
    }
    match std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(file) => verify_and_tighten_file(&file, path, "preferences database", expected_uid),
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
            if tighten_existing_file(path, "preferences database", expected_uid)? {
                Ok(())
            } else {
                Err(CoreError::Storage(format!(
                    "preferences database '{}' disappeared during open",
                    path.display()
                )))
            }
        }
        Err(err) => Err(CoreError::Storage(format!(
            "failed to create preferences database '{}': {err}",
            path.display()
        ))),
    }
}

#[cfg(unix)]
fn tighten_existing_sidecar(path: &Path, expected_uid: u32) -> Result<()> {
    let _ = tighten_existing_file(path, "preferences sidecar", expected_uid)?;
    Ok(())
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
    fn make_temp_prefs_dir(prefix: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("{prefix}-{}", Uuid::now_v7()));
        std::fs::create_dir_all(&dir).expect("create test dir");
        dir
    }

    #[cfg(unix)]
    #[test]
    fn user_prefs_store_open_sets_private_dir_and_0600_db_on_create() {
        use std::os::unix::fs::PermissionsExt;

        let dir = make_temp_prefs_dir("grein-prefs-create");
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755))
            .expect("chmod 0755 dir");
        let db_path = dir.join("grein.db");

        let store = UserPrefsStore::open(&db_path).expect("open prefs store");
        drop(store);
        let dir_mode = std::fs::metadata(&dir)
            .expect("dir meta")
            .permissions()
            .mode()
            & 0o777;
        let db_mode = std::fs::metadata(&db_path)
            .expect("db meta")
            .permissions()
            .mode()
            & 0o777;
        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(dir_mode, 0o700);
        assert_eq!(db_mode, 0o600);
    }

    #[cfg(unix)]
    #[test]
    fn user_prefs_store_open_tightens_loose_db_permissions_on_reopen() {
        use std::os::unix::fs::PermissionsExt;

        let dir = make_temp_prefs_dir("grein-prefs-reopen");
        let db_path = dir.join("grein.db");
        let store = UserPrefsStore::open(&db_path).expect("open prefs store");
        drop(store);

        std::fs::set_permissions(&db_path, std::fs::Permissions::from_mode(0o644))
            .expect("chmod 0644 db");
        let reopened = UserPrefsStore::open(&db_path).expect("reopen prefs store");
        drop(reopened);
        let tightened_mode = std::fs::metadata(&db_path)
            .expect("db meta after reopen")
            .permissions()
            .mode()
            & 0o777;
        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(tightened_mode, 0o600);
    }

    #[cfg(unix)]
    #[test]
    fn user_prefs_store_open_rejects_symlink_db() {
        let dir = make_temp_prefs_dir("grein-prefs-symlink");
        let target_db = dir.join("target.db");
        std::fs::write(&target_db, b"").expect("write target");
        let symlink_db = dir.join("link.db");
        std::os::unix::fs::symlink(&target_db, &symlink_db).expect("symlink db");

        let res = UserPrefsStore::open(&symlink_db);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(res.is_err());
    }

    #[cfg(unix)]
    #[test]
    fn user_prefs_store_open_tightens_existing_wal_and_shm_sidecars() {
        use std::os::unix::fs::PermissionsExt;

        let dir = make_temp_prefs_dir("grein-prefs-sidecars");
        let db_path = dir.join("grein.db");
        let store = UserPrefsStore::open(&db_path).expect("open prefs store");
        store
            .set_theme("dracula")
            .expect("write pref to create wal/shm");
        let wal_path = sidecar_path(&db_path, "-wal");
        let shm_path = sidecar_path(&db_path, "-shm");
        std::fs::set_permissions(&wal_path, std::fs::Permissions::from_mode(0o644))
            .expect("chmod 0644 wal");
        std::fs::set_permissions(&shm_path, std::fs::Permissions::from_mode(0o644))
            .expect("chmod 0644 shm");

        let reopened = UserPrefsStore::open(&db_path).expect("reopen prefs store");
        let wal_mode = std::fs::metadata(&wal_path)
            .expect("wal meta")
            .permissions()
            .mode()
            & 0o777;
        let shm_mode = std::fs::metadata(&shm_path)
            .expect("shm meta")
            .permissions()
            .mode()
            & 0o777;
        drop(reopened);
        drop(store);
        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(wal_mode, 0o600);
        assert_eq!(shm_mode, 0o600);
    }

    #[cfg(unix)]
    #[test]
    fn user_prefs_store_open_rejects_symlink_wal_sidecar() {
        let dir = make_temp_prefs_dir("grein-prefs-wal-symlink");
        let db_path = dir.join("grein.db");
        let target = dir.join("target.wal");
        std::fs::write(&target, b"").expect("write target");
        let wal_path = sidecar_path(&db_path, "-wal");
        std::os::unix::fs::symlink(&target, &wal_path).expect("symlink wal");

        let res = UserPrefsStore::open(&db_path);
        let db_exists = db_path.exists();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(res.is_err());
        assert!(
            !db_exists,
            "rejected sidecar must not leave a stray db file"
        );
    }

    #[test]
    fn user_prefs_store_open_rejects_bare_relative_path_without_modifying_cwd() {
        #[cfg(unix)]
        let before_mode = {
            use std::os::unix::fs::PermissionsExt;
            std::fs::metadata(".")
                .expect("cwd meta")
                .permissions()
                .mode()
                & 0o777
        };

        for raw in [
            "grein.db",
            "./grein.db",
            "././grein.db",
            "../grein.db",
            "sub/../grein.db",
            "sub/./grein.db",
            "sub/././grein.db",
            "sub/.//grein.db",
            "sub/..//grein.db",
            "//grein.db",
            "/grein.db",
            "/",
        ] {
            let err = UserPrefsStore::open(Path::new(raw))
                .expect_err("non-explicit parent path must fail");
            assert!(
                matches!(err, CoreError::Storage(_)),
                "expected CoreError::Storage for {raw}, got {err:?}"
            );
        }

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let after_mode = std::fs::metadata(".")
                .expect("cwd meta after")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(after_mode, before_mode);
        }
    }

    #[cfg(unix)]
    #[test]
    fn user_prefs_store_open_rejects_symlink_parent_with_dot_segment() {
        use std::os::unix::fs::PermissionsExt;

        let base = make_temp_prefs_dir("grein-prefs-sym-dot");
        let target = base.join("target");
        std::fs::create_dir_all(&target).expect("create target dir");
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755))
            .expect("chmod 0755 target");
        let link = base.join("sub");
        std::os::unix::fs::symlink(&target, &link).expect("symlink sub");

        let err = UserPrefsStore::open(&base.join("sub/./grein.db"))
            .expect_err("symlink parent with trailing dot segment must fail");
        let target_mode = std::fs::metadata(&target)
            .expect("target meta")
            .permissions()
            .mode()
            & 0o777;
        let db_exists = target.join("grein.db").exists();
        let _ = std::fs::remove_dir_all(&base);

        assert!(
            matches!(err, CoreError::Storage(_)),
            "expected CoreError::Storage, got {err:?}"
        );
        assert_eq!(target_mode, 0o755);
        assert!(!db_exists);
    }

    #[cfg(unix)]
    #[test]
    fn user_prefs_store_open_accepts_nested_relative_path() {
        use std::os::unix::fs::PermissionsExt;
        use std::path::Component;

        let base = make_temp_prefs_dir("grein-prefs-rel-nested");
        let canon_base = base.canonicalize().expect("canonicalize temp dir");
        let cwd = std::env::current_dir().expect("current dir");
        let mut rel_base = PathBuf::new();
        for comp in cwd.components() {
            if matches!(comp, Component::Normal(_)) {
                rel_base.push("..");
            }
        }
        for comp in canon_base.components() {
            if let Component::Normal(part) = comp {
                rel_base.push(part);
            }
        }
        let nested_rel = rel_base.join("nested");
        let db_rel = nested_rel.join("grein.db");
        assert!(db_rel.is_relative());

        let store = UserPrefsStore::open(&db_rel).expect("open nested relative prefs store");
        drop(store);
        let dir_mode = std::fs::metadata(canon_base.join("nested"))
            .expect("nested dir meta")
            .permissions()
            .mode()
            & 0o777;
        let db_mode = std::fs::metadata(canon_base.join("nested").join("grein.db"))
            .expect("db meta")
            .permissions()
            .mode()
            & 0o777;
        let _ = std::fs::remove_dir_all(&base);

        assert_eq!(dir_mode, 0o700);
        assert_eq!(db_mode, 0o600);
    }
}

#[cfg(test)]
#[path = "tests_open.rs"]
mod tests_open;
