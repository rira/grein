use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use grein_core::error::Result as CoreResult;
use grein_core::model::NodeId;
use grein_core::port::outbound::PreferenceRepository;
use grein_core::prefs::{
    ChromeVisibilityPrefs, ImportReport, SettingsFormat, SettingsPatch, SettingsSnapshot,
    UserPrefsStore,
};
use grein_core::profiles::{ProfileConfig, ProfileSummary};

/// Ephemeral workspace directory guard for `--sandbox` mode.
///
/// Created in the system temporary directory and removed on drop.
pub struct SandboxTempDir {
    path: PathBuf,
}

impl SandboxTempDir {
    pub fn create() -> io::Result<Self> {
        let unique = NodeId::new().0;
        let dir = std::env::temp_dir().join(format!("grein-sandbox-{}-{unique}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        let state_dir = dir.join("state");
        std::fs::create_dir_all(&state_dir)?;
        Ok(Self { path: dir })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for SandboxTempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// Read-only overlay over user preferences for `--sandbox` mode.
///
/// Seeds an in-memory preference store from the user's real preferences DB
/// (if present on disk) and absorbs all subsequent writes in memory only.
pub struct SandboxPreferenceRepository {
    overlay: UserPrefsStore,
}

impl SandboxPreferenceRepository {
    pub fn from_path(path: Option<&Path>) -> CoreResult<Self> {
        let overlay = match path.filter(|p| p.exists()) {
            Some(prefs_path) => UserPrefsStore::open_read_only_snapshot(prefs_path)?,
            None => UserPrefsStore::in_memory()?,
        };
        Ok(Self { overlay })
    }

    pub fn empty() -> CoreResult<Self> {
        Ok(Self {
            overlay: UserPrefsStore::in_memory()?,
        })
    }
}

impl PreferenceRepository for SandboxPreferenceRepository {
    fn get(&self, namespace: &str, key: &str) -> CoreResult<Option<String>> {
        self.overlay.get(namespace, key)
    }

    fn set(&self, namespace: &str, key: &str, value: &str) -> CoreResult<()> {
        self.overlay.set(namespace, key, value)
    }

    fn delete(&self, namespace: &str, key: &str) -> CoreResult<bool> {
        self.overlay.delete(namespace, key)
    }

    fn list_namespace(&self, namespace: &str) -> CoreResult<BTreeMap<String, String>> {
        self.overlay.list_namespace(namespace)
    }

    fn keybindings(&self) -> CoreResult<BTreeMap<String, String>> {
        self.overlay.keybindings()
    }

    fn set_keybinding(&self, action: &str, binding: &str) -> CoreResult<()> {
        self.overlay.set_keybinding(action, binding)
    }

    fn remove_keybinding(&self, action: &str) -> CoreResult<bool> {
        self.overlay.remove_keybinding(action)
    }

    fn clear_keybindings(&self) -> CoreResult<usize> {
        self.overlay.clear_keybindings()
    }

    fn theme(&self) -> CoreResult<Option<String>> {
        self.overlay.theme()
    }

    fn set_theme(&self, name: &str) -> CoreResult<()> {
        self.overlay.set_theme(name)
    }

    fn theme_prefs(&self) -> CoreResult<BTreeMap<String, String>> {
        self.overlay.theme_prefs()
    }

    fn set_theme_pref(&self, key: &str, value: &str) -> CoreResult<()> {
        self.overlay.set_theme_pref(key, value)
    }

    fn set_theme_color_override(&self, token: &str, value: Option<&str>) -> CoreResult<()> {
        self.overlay.set_theme_color_override(token, value)
    }

    fn clear_theme_prefs(&self) -> CoreResult<usize> {
        self.overlay.clear_theme_prefs()
    }

    fn ui_prefs(&self) -> CoreResult<BTreeMap<String, String>> {
        self.overlay.ui_prefs()
    }

    fn set_ui_pref(&self, key: &str, value: &str) -> CoreResult<()> {
        self.overlay.set_ui_pref(key, value)
    }

    fn clear_ui_prefs(&self) -> CoreResult<usize> {
        self.overlay.clear_ui_prefs()
    }

    fn chrome_visibility(&self) -> CoreResult<ChromeVisibilityPrefs> {
        self.overlay.chrome_visibility()
    }

    fn set_chrome_visibility(&self, prefs: &ChromeVisibilityPrefs) -> CoreResult<()> {
        self.overlay.set_chrome_visibility(prefs)
    }

    fn clear_chrome_visibility(&self) -> CoreResult<usize> {
        self.overlay.clear_chrome_visibility()
    }

    fn keymap_profile(&self) -> CoreResult<Option<String>> {
        self.overlay.keymap_profile()
    }

    fn set_keymap_profile(&self, profile: Option<&str>) -> CoreResult<()> {
        self.overlay.set_keymap_profile(profile)
    }

    fn bang_interactive_shell(&self) -> CoreResult<bool> {
        self.overlay.bang_interactive_shell()
    }

    fn set_bang_interactive_shell(&self, interactive: bool) -> CoreResult<()> {
        self.overlay.set_bang_interactive_shell(interactive)
    }

    fn bang_shell_rc(&self) -> CoreResult<Option<String>> {
        self.overlay.bang_shell_rc()
    }

    fn set_bang_shell_rc(&self, rc_path: Option<&str>) -> CoreResult<()> {
        self.overlay.set_bang_shell_rc(rc_path)
    }

    fn list_profiles(&self) -> CoreResult<Vec<ProfileConfig>> {
        self.overlay.list_profiles()
    }

    fn list_profile_summaries(&self) -> CoreResult<Vec<ProfileSummary>> {
        self.overlay.list_profile_summaries()
    }

    fn get_profile(&self, name: &str) -> CoreResult<Option<ProfileConfig>> {
        self.overlay.get_profile(name)
    }

    fn upsert_profile(&self, profile: &ProfileConfig) -> CoreResult<()> {
        self.overlay.upsert_profile(profile)
    }

    fn delete_profile(&self, name: &str) -> CoreResult<bool> {
        self.overlay.delete_profile(name)
    }

    fn default_profile(&self) -> CoreResult<String> {
        self.overlay.default_profile()
    }

    fn set_default_profile(&self, name: &str) -> CoreResult<()> {
        self.overlay.set_default_profile(name)
    }

    fn export_snapshot(&self, only_sections: Option<&[String]>) -> CoreResult<SettingsSnapshot> {
        self.overlay.export_snapshot(only_sections)
    }

    fn export_string(
        &self,
        format: SettingsFormat,
        only_sections: Option<&[String]>,
    ) -> CoreResult<String> {
        self.overlay.export_string(format, only_sections)
    }

    fn import_patch(
        &self,
        patch: &SettingsPatch,
        only_sections: Option<&[String]>,
        replace_all: bool,
    ) -> CoreResult<ImportReport> {
        self.overlay.import_patch(patch, only_sections, replace_all)
    }

    fn import_str(
        &self,
        raw: &str,
        format: Option<SettingsFormat>,
        only_sections: Option<&[String]>,
        replace_all: bool,
    ) -> CoreResult<ImportReport> {
        self.overlay.import_str(raw, format, only_sections, replace_all)
    }

    fn import_theme_str(
        &self,
        raw: &str,
        format: Option<SettingsFormat>,
        replace_theme: bool,
    ) -> CoreResult<ImportReport> {
        self.overlay.import_theme_str(raw, format, replace_theme)
    }
}
