mod preference_sync;
mod profiles;
mod providers;
mod session_ops;
mod stream_bridge;
mod tui_to_engine;
mod turn_error_dedup;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_autocomplete;
#[cfg(test)]
mod tests_hardening;
#[cfg(test)]
mod tests_session_prefs;
#[cfg(test)]
mod tests_terminals;
#[cfg(test)]
mod tests_tui_to_engine;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use grein_core::error::Result as CoreResult;
use grein_core::port::outbound::PreferenceRepository;
use grein_core::prefs::{
    default_prefs_db_path, validate_theme_color_override, validate_tool_approval_policy,
    ChromeVisibilityPrefs, ImportReport, SettingsFormat, SettingsPatch, SettingsSnapshot,
    UserPrefsStore,
};
use grein_core::profiles::{
    validate_profile_name, ProfileConfig, ProfileSummary, DEFAULT_PROFILE_NAME,
};

pub use tui_to_engine::{EngineClientPort, InitialSessionMode};

/// Lazy [`PreferenceRepository`] backing [`EngineClientPort`].
///
/// Captures the configured path at composition time (or reads from env when
/// built via [`LazyPrefsRepository::from_env`]) and avoids creating an empty
/// preferences database on disk during read-only loads.
pub struct LazyPrefsRepository {
    fixed_path: Option<Option<PathBuf>>,
    cached: Mutex<Option<(PathBuf, Arc<UserPrefsStore>)>>,
}

impl LazyPrefsRepository {
    pub fn for_path(path: Option<PathBuf>) -> Self {
        Self {
            fixed_path: Some(path),
            cached: Mutex::new(None),
        }
    }

    pub fn from_env() -> Self {
        Self {
            fixed_path: None,
            cached: Mutex::new(None),
        }
    }

    fn resolve_path(&self) -> Option<PathBuf> {
        match &self.fixed_path {
            Some(path) => path.clone(),
            None => default_prefs_db_path(),
        }
    }

    fn open_cached(&self, path: &Path) -> CoreResult<Arc<UserPrefsStore>> {
        let mut guard = self.cached.lock().unwrap_or_else(|p| p.into_inner());
        if let Some((cached_path, store)) = guard.as_ref() {
            if cached_path == path {
                return Ok(Arc::clone(store));
            }
        }
        let store = Arc::new(UserPrefsStore::open(path)?);
        *guard = Some((path.to_path_buf(), Arc::clone(&store)));
        Ok(store)
    }

    fn store_if_exists(&self) -> CoreResult<Option<Arc<UserPrefsStore>>> {
        let Some(path) = self.resolve_path() else {
            return Ok(None);
        };
        if !path.exists() {
            return Ok(None);
        }
        self.open_cached(&path).map(Some)
    }

    fn store_for_write(&self) -> CoreResult<Option<Arc<UserPrefsStore>>> {
        let Some(path) = self.resolve_path() else {
            return Ok(None);
        };
        self.open_cached(&path).map(Some)
    }
}

impl PreferenceRepository for LazyPrefsRepository {
    fn get(&self, namespace: &str, key: &str) -> CoreResult<Option<String>> {
        match self.store_if_exists()? {
            Some(store) => store.get(namespace, key),
            None => Ok(None),
        }
    }

    fn set(&self, namespace: &str, key: &str, value: &str) -> CoreResult<()> {
        if let Some(store) = self.store_for_write()? {
            store.set(namespace, key, value)?;
        }
        Ok(())
    }

    fn delete(&self, namespace: &str, key: &str) -> CoreResult<bool> {
        match self.store_for_write()? {
            Some(store) => store.delete(namespace, key),
            None => Ok(false),
        }
    }

    fn list_namespace(&self, namespace: &str) -> CoreResult<BTreeMap<String, String>> {
        match self.store_if_exists()? {
            Some(store) => store.list_namespace(namespace),
            None => Ok(BTreeMap::new()),
        }
    }

    fn keybindings(&self) -> CoreResult<BTreeMap<String, String>> {
        match self.store_if_exists()? {
            Some(store) => store.keybindings(),
            None => Ok(BTreeMap::new()),
        }
    }

    fn set_keybinding(&self, action: &str, binding: &str) -> CoreResult<()> {
        if let Some(store) = self.store_for_write()? {
            store.set_keybinding(action, binding)?;
        }
        Ok(())
    }

    fn remove_keybinding(&self, action: &str) -> CoreResult<bool> {
        match self.store_for_write()? {
            Some(store) => store.remove_keybinding(action),
            None => Ok(false),
        }
    }

    fn clear_keybindings(&self) -> CoreResult<usize> {
        match self.store_for_write()? {
            Some(store) => store.clear_keybindings(),
            None => Ok(0),
        }
    }

    fn theme(&self) -> CoreResult<Option<String>> {
        match self.store_if_exists()? {
            Some(store) => store.theme(),
            None => Ok(None),
        }
    }

    fn set_theme(&self, name: &str) -> CoreResult<()> {
        if let Some(store) = self.store_for_write()? {
            store.set_theme(name)?;
        }
        Ok(())
    }

    fn theme_prefs(&self) -> CoreResult<BTreeMap<String, String>> {
        match self.store_if_exists()? {
            Some(store) => store.theme_prefs(),
            None => Ok(BTreeMap::new()),
        }
    }

    fn set_theme_pref(&self, key: &str, value: &str) -> CoreResult<()> {
        if let Some(store) = self.store_for_write()? {
            store.set_theme_pref(key, value)?;
        }
        Ok(())
    }

    fn set_theme_color_override(&self, token: &str, value: Option<&str>) -> CoreResult<()> {
        let (normalized_token, normalized_value) = validate_theme_color_override(token, value)?;
        match normalized_value {
            Some(trimmed) => {
                if let Some(store) = self.store_for_write()? {
                    store.set_theme_color_override(normalized_token, Some(trimmed))?;
                }
            }
            None => {
                if let Some(store) = self.store_if_exists()? {
                    store.set_theme_color_override(normalized_token, None)?;
                }
            }
        }
        Ok(())
    }

    fn clear_theme_prefs(&self) -> CoreResult<usize> {
        match self.store_for_write()? {
            Some(store) => store.clear_theme_prefs(),
            None => Ok(0),
        }
    }

    fn ui_prefs(&self) -> CoreResult<BTreeMap<String, String>> {
        match self.store_if_exists()? {
            Some(store) => store.ui_prefs(),
            None => Ok(BTreeMap::new()),
        }
    }

    fn set_ui_pref(&self, key: &str, value: &str) -> CoreResult<()> {
        if let Some(store) = self.store_for_write()? {
            store.set_ui_pref(key, value)?;
        }
        Ok(())
    }

    fn clear_ui_prefs(&self) -> CoreResult<usize> {
        match self.store_for_write()? {
            Some(store) => store.clear_ui_prefs(),
            None => Ok(0),
        }
    }

    fn chrome_visibility(&self) -> CoreResult<ChromeVisibilityPrefs> {
        match self.store_if_exists()? {
            Some(store) => store.chrome_visibility(),
            None => Ok(ChromeVisibilityPrefs::default()),
        }
    }

    fn set_chrome_visibility(&self, prefs: &ChromeVisibilityPrefs) -> CoreResult<()> {
        if let Some(store) = self.store_for_write()? {
            store.set_chrome_visibility(prefs)?;
        }
        Ok(())
    }

    fn clear_chrome_visibility(&self) -> CoreResult<usize> {
        match self.store_for_write()? {
            Some(store) => store.clear_chrome_visibility(),
            None => Ok(0),
        }
    }

    fn keymap_profile(&self) -> CoreResult<Option<String>> {
        match self.store_if_exists()? {
            Some(store) => store.keymap_profile(),
            None => Ok(None),
        }
    }

    fn set_keymap_profile(&self, profile: Option<&str>) -> CoreResult<()> {
        if let Some(store) = self.store_for_write()? {
            store.set_keymap_profile(profile)?;
        }
        Ok(())
    }

    fn bang_interactive_shell(&self) -> CoreResult<bool> {
        match self.store_if_exists()? {
            Some(store) => store.bang_interactive_shell(),
            None => Ok(false),
        }
    }

    fn set_bang_interactive_shell(&self, interactive: bool) -> CoreResult<()> {
        if let Some(store) = self.store_for_write()? {
            store.set_bang_interactive_shell(interactive)?;
        }
        Ok(())
    }

    fn bang_shell_rc(&self) -> CoreResult<Option<String>> {
        match self.store_if_exists()? {
            Some(store) => store.bang_shell_rc(),
            None => Ok(None),
        }
    }

    fn set_bang_shell_rc(&self, rc_path: Option<&str>) -> CoreResult<()> {
        if let Some(store) = self.store_for_write()? {
            store.set_bang_shell_rc(rc_path)?;
        }
        Ok(())
    }

    fn tool_approval_policy(&self) -> CoreResult<String> {
        match self.store_if_exists()? {
            Some(store) => store.tool_approval_policy(),
            None => Ok("safe".to_string()),
        }
    }

    fn set_tool_approval_policy(&self, policy: &str) -> CoreResult<()> {
        let normalized = validate_tool_approval_policy(policy)?;
        if let Some(store) = self.store_for_write()? {
            store.set_tool_approval_policy(normalized)?;
        }
        Ok(())
    }

    fn list_profiles(&self) -> CoreResult<Vec<ProfileConfig>> {
        match self.store_if_exists()? {
            Some(store) => store.list_profiles(),
            None => Ok(vec![ProfileConfig::builtin_default()]),
        }
    }

    fn list_profile_summaries(&self) -> CoreResult<Vec<ProfileSummary>> {
        match self.store_if_exists()? {
            Some(store) => store.list_profile_summaries(),
            None => Ok(vec![ProfileConfig::builtin_default().summary(true)]),
        }
    }

    fn get_profile(&self, name: &str) -> CoreResult<Option<ProfileConfig>> {
        match self.store_if_exists()? {
            Some(store) => store.get_profile(name),
            None => {
                let normalized = validate_profile_name(name)?;
                if normalized == DEFAULT_PROFILE_NAME {
                    Ok(Some(ProfileConfig::builtin_default()))
                } else {
                    Ok(None)
                }
            }
        }
    }

    fn upsert_profile(&self, profile: &ProfileConfig) -> CoreResult<()> {
        if let Some(store) = self.store_for_write()? {
            store.upsert_profile(profile)?;
        }
        Ok(())
    }

    fn delete_profile(&self, name: &str) -> CoreResult<bool> {
        match self.store_for_write()? {
            Some(store) => store.delete_profile(name),
            None => Ok(false),
        }
    }

    fn default_profile(&self) -> CoreResult<String> {
        match self.store_if_exists()? {
            Some(store) => store.default_profile(),
            None => Ok(DEFAULT_PROFILE_NAME.to_string()),
        }
    }

    fn set_default_profile(&self, name: &str) -> CoreResult<()> {
        if let Some(store) = self.store_for_write()? {
            store.set_default_profile(name)?;
        }
        Ok(())
    }

    fn export_snapshot(&self, only_sections: Option<&[String]>) -> CoreResult<SettingsSnapshot> {
        match self.store_if_exists()? {
            Some(store) => store.export_snapshot(only_sections),
            None => UserPrefsStore::in_memory()?.export_snapshot(only_sections),
        }
    }

    fn export_string(
        &self,
        format: SettingsFormat,
        only_sections: Option<&[String]>,
    ) -> CoreResult<String> {
        match self.store_if_exists()? {
            Some(store) => store.export_string(format, only_sections),
            None => UserPrefsStore::in_memory()?.export_string(format, only_sections),
        }
    }

    fn import_patch(
        &self,
        patch: &SettingsPatch,
        only_sections: Option<&[String]>,
        replace_all: bool,
    ) -> CoreResult<ImportReport> {
        match self.store_for_write()? {
            Some(store) => store.import_patch(patch, only_sections, replace_all),
            None => Ok(ImportReport::default()),
        }
    }

    fn import_str(
        &self,
        raw: &str,
        format: Option<SettingsFormat>,
        only_sections: Option<&[String]>,
        replace_all: bool,
    ) -> CoreResult<ImportReport> {
        match self.store_for_write()? {
            Some(store) => store.import_str(raw, format, only_sections, replace_all),
            None => Ok(ImportReport::default()),
        }
    }

    fn import_theme_str(
        &self,
        raw: &str,
        format: Option<SettingsFormat>,
        replace_theme: bool,
    ) -> CoreResult<ImportReport> {
        match self.store_for_write()? {
            Some(store) => store.import_theme_str(raw, format, replace_theme),
            None => Ok(ImportReport::default()),
        }
    }
}

#[cfg(test)]
macro_rules! impl_default_auxiliary_ports {
    ($ty:ty) => {
        #[async_trait::async_trait]
        impl crate::engine::ShellUseCasePort for $ty {
            async fn run_shell_command(
                &self,
                _thread_id: &str,
                _command: &str,
            ) -> Result<crate::engine::ShellCommandResult, crate::engine::EngineError> {
                unreachable!()
            }
        }
        impl crate::engine::ProfileUseCasePort for $ty {}
        impl crate::engine::ServerInfoPort for $ty {}
        impl crate::engine::AgentSessionPort for $ty {}
        impl crate::engine::TerminalPtyUseCasePort for $ty {}
        impl crate::engine::WorktreeUseCasePort for $ty {}
        impl crate::engine::AutocompleteContextPort for $ty {}
    };
}

#[cfg(test)]
pub(super) use impl_default_auxiliary_ports;
