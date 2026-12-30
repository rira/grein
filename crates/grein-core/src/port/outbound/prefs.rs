use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::error::{CoreError, Result};
use crate::paths::{canonical_repo_root_key, repo_key_matches_canonical};
use crate::prefs::{
    ChromeVisibilityPrefs, ImportReport, SettingsFormat, SettingsPatch, SettingsSnapshot,
    WORKSPACE_NAMESPACE, WORKSPACE_WORKTREE_ROOTS_NAMESPACE, WORKTREE_ROOT_KEY,
};
use crate::profiles::{ProfileConfig, ProfileSummary};

/// Narrow outbound persistence port for key-value, theme, keybinding, and UI preferences.
pub trait KvPreferenceStore: Send + Sync {
    fn get(&self, namespace: &str, key: &str) -> Result<Option<String>>;
    fn set(&self, namespace: &str, key: &str, value: &str) -> Result<()>;
    fn delete(&self, namespace: &str, key: &str) -> Result<bool>;
    fn list_namespace(&self, namespace: &str) -> Result<BTreeMap<String, String>>;

    fn keybindings(&self) -> Result<BTreeMap<String, String>>;
    fn set_keybinding(&self, action: &str, binding: &str) -> Result<()>;
    fn remove_keybinding(&self, action: &str) -> Result<bool>;
    fn clear_keybindings(&self) -> Result<usize>;

    fn theme(&self) -> Result<Option<String>>;
    fn set_theme(&self, name: &str) -> Result<()>;
    fn theme_prefs(&self) -> Result<BTreeMap<String, String>>;
    fn set_theme_pref(&self, key: &str, value: &str) -> Result<()>;
    fn set_theme_color_override(&self, token: &str, value: Option<&str>) -> Result<()>;
    fn clear_theme_prefs(&self) -> Result<usize>;

    fn ui_prefs(&self) -> Result<BTreeMap<String, String>>;
    fn set_ui_pref(&self, key: &str, value: &str) -> Result<()>;
    fn clear_ui_prefs(&self) -> Result<usize>;

    fn chrome_visibility(&self) -> Result<ChromeVisibilityPrefs>;
    fn set_chrome_visibility(&self, prefs: &ChromeVisibilityPrefs) -> Result<()>;
    fn clear_chrome_visibility(&self) -> Result<usize>;

    fn keymap_profile(&self) -> Result<Option<String>>;
    fn set_keymap_profile(&self, profile: Option<&str>) -> Result<()>;

    fn bang_interactive_shell(&self) -> Result<bool>;
    fn set_bang_interactive_shell(&self, interactive: bool) -> Result<()>;

    fn bang_shell_rc(&self) -> Result<Option<String>>;
    fn set_bang_shell_rc(&self, rc_path: Option<&str>) -> Result<()>;

    fn tool_approval_policy(&self) -> Result<String>;
    fn set_tool_approval_policy(&self, policy: &str) -> Result<()>;
}

/// Narrow outbound persistence port for execution profile configuration and defaults.
pub trait ProfileRepository: Send + Sync {
    fn list_profiles(&self) -> Result<Vec<ProfileConfig>>;
    fn list_profile_summaries(&self) -> Result<Vec<ProfileSummary>>;
    fn get_profile(&self, name: &str) -> Result<Option<ProfileConfig>>;
    fn upsert_profile(&self, profile: &ProfileConfig) -> Result<()>;
    fn delete_profile(&self, name: &str) -> Result<bool>;
    fn default_profile(&self) -> Result<String>;
    fn set_default_profile(&self, name: &str) -> Result<()>;
}

/// Narrow outbound port for importing and exporting preference snapshots and themes.
pub trait SettingsTransferPort: Send + Sync {
    fn export_snapshot(&self, only_sections: Option<&[String]>) -> Result<SettingsSnapshot>;
    fn export_string(
        &self,
        format: SettingsFormat,
        only_sections: Option<&[String]>,
    ) -> Result<String>;
    fn import_patch(
        &self,
        patch: &SettingsPatch,
        only_sections: Option<&[String]>,
        replace_all: bool,
    ) -> Result<ImportReport>;
    fn import_str(
        &self,
        raw: &str,
        format: Option<SettingsFormat>,
        only_sections: Option<&[String]>,
        replace_all: bool,
    ) -> Result<ImportReport>;
    fn import_theme_str(
        &self,
        raw: &str,
        format: Option<SettingsFormat>,
        replace_theme: bool,
    ) -> Result<ImportReport>;
}

/// Outbound persistence facade for user preferences and settings import/export.
pub trait PreferenceRepository: Send + Sync {
    fn get(&self, namespace: &str, key: &str) -> Result<Option<String>>;
    fn set(&self, namespace: &str, key: &str, value: &str) -> Result<()>;
    fn delete(&self, namespace: &str, key: &str) -> Result<bool>;
    fn list_namespace(&self, namespace: &str) -> Result<BTreeMap<String, String>>;

    fn keybindings(&self) -> Result<BTreeMap<String, String>>;
    fn set_keybinding(&self, action: &str, binding: &str) -> Result<()>;
    fn remove_keybinding(&self, action: &str) -> Result<bool>;
    fn clear_keybindings(&self) -> Result<usize>;

    fn theme(&self) -> Result<Option<String>>;
    fn set_theme(&self, name: &str) -> Result<()>;
    fn theme_prefs(&self) -> Result<BTreeMap<String, String>>;
    fn set_theme_pref(&self, key: &str, value: &str) -> Result<()>;
    fn set_theme_color_override(&self, token: &str, value: Option<&str>) -> Result<()>;
    fn clear_theme_prefs(&self) -> Result<usize>;

    fn ui_prefs(&self) -> Result<BTreeMap<String, String>>;
    fn set_ui_pref(&self, key: &str, value: &str) -> Result<()>;
    fn clear_ui_prefs(&self) -> Result<usize>;

    fn chrome_visibility(&self) -> Result<ChromeVisibilityPrefs> {
        Ok(ChromeVisibilityPrefs::default())
    }
    fn set_chrome_visibility(&self, prefs: &ChromeVisibilityPrefs) -> Result<()>;
    fn clear_chrome_visibility(&self) -> Result<usize>;

    fn keymap_profile(&self) -> Result<Option<String>> {
        Ok(None)
    }
    fn set_keymap_profile(&self, profile: Option<&str>) -> Result<()>;

    fn bang_interactive_shell(&self) -> Result<bool> {
        Ok(false)
    }
    fn set_bang_interactive_shell(&self, interactive: bool) -> Result<()>;

    fn bang_shell_rc(&self) -> Result<Option<String>> {
        Ok(None)
    }
    fn set_bang_shell_rc(&self, rc_path: Option<&str>) -> Result<()>;

    fn tool_approval_policy(&self) -> Result<String> {
        Ok("safe".to_string())
    }
    fn set_tool_approval_policy(&self, policy: &str) -> Result<()>;

    fn worktree_root(&self) -> Result<Option<PathBuf>> {
        let raw = self.get(WORKSPACE_NAMESPACE, WORKTREE_ROOT_KEY)?;
        Ok(raw
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from))
    }

    fn set_worktree_root(&self, root: Option<&Path>) -> Result<()> {
        match root {
            Some(path) => {
                let raw = path.to_str().ok_or_else(|| {
                    CoreError::Validation("worktree root path must be valid UTF-8".to_string())
                })?;
                self.set(WORKSPACE_NAMESPACE, WORKTREE_ROOT_KEY, raw)
            }
            None => {
                let _ = self.delete(WORKSPACE_NAMESPACE, WORKTREE_ROOT_KEY)?;
                Ok(())
            }
        }
    }

    fn repo_worktree_root(&self, primary_repo_root: &Path) -> Result<Option<PathBuf>> {
        let canon_key = canonical_repo_root_key(primary_repo_root)?;
        if let Some(raw) = self.get(WORKSPACE_WORKTREE_ROOTS_NAMESPACE, &canon_key)? {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                return Ok(Some(PathBuf::from(trimmed)));
            }
        }
        let canon_path = Path::new(&canon_key);
        for (stored_key, value) in self.list_namespace(WORKSPACE_WORKTREE_ROOTS_NAMESPACE)? {
            let trimmed = value.trim();
            if !trimmed.is_empty() && repo_key_matches_canonical(&stored_key, canon_path) {
                return Ok(Some(PathBuf::from(trimmed)));
            }
        }
        Ok(None)
    }

    fn set_repo_worktree_root(&self, primary_repo_root: &Path, root: Option<&Path>) -> Result<()> {
        let canon_key = canonical_repo_root_key(primary_repo_root)?;
        match root {
            Some(path) => {
                let raw = path.to_str().ok_or_else(|| {
                    CoreError::Validation("worktree root path must be valid UTF-8".to_string())
                })?;
                self.set(WORKSPACE_WORKTREE_ROOTS_NAMESPACE, &canon_key, raw)
            }
            None => {
                let _ = self.delete(WORKSPACE_WORKTREE_ROOTS_NAMESPACE, &canon_key)?;
                let canon_path = Path::new(&canon_key);
                for (stored_key, _) in self.list_namespace(WORKSPACE_WORKTREE_ROOTS_NAMESPACE)? {
                    if repo_key_matches_canonical(&stored_key, canon_path) {
                        let _ = self.delete(WORKSPACE_WORKTREE_ROOTS_NAMESPACE, &stored_key)?;
                    }
                }
                Ok(())
            }
        }
    }

    fn repo_worktree_roots(&self) -> Result<BTreeMap<String, String>> {
        self.list_namespace(WORKSPACE_WORKTREE_ROOTS_NAMESPACE)
    }

    fn list_profiles(&self) -> Result<Vec<ProfileConfig>> {
        Ok(vec![ProfileConfig::builtin_default()])
    }
    fn list_profile_summaries(&self) -> Result<Vec<ProfileSummary>> {
        let default_name = self.default_profile()?;
        Ok(self
            .list_profiles()?
            .into_iter()
            .map(|p| {
                let is_default = p.name == default_name;
                p.summary(is_default)
            })
            .collect())
    }
    fn get_profile(&self, name: &str) -> Result<Option<ProfileConfig>> {
        if name.trim().eq_ignore_ascii_case("default") {
            Ok(Some(ProfileConfig::builtin_default()))
        } else {
            Ok(None)
        }
    }
    fn upsert_profile(&self, profile: &ProfileConfig) -> Result<()>;
    fn delete_profile(&self, name: &str) -> Result<bool>;
    fn default_profile(&self) -> Result<String> {
        Ok("default".to_string())
    }
    fn set_default_profile(&self, name: &str) -> Result<()>;

    fn export_snapshot(&self, only_sections: Option<&[String]>) -> Result<SettingsSnapshot>;
    fn export_string(
        &self,
        format: SettingsFormat,
        only_sections: Option<&[String]>,
    ) -> Result<String>;
    fn import_patch(
        &self,
        patch: &SettingsPatch,
        only_sections: Option<&[String]>,
        replace_all: bool,
    ) -> Result<ImportReport>;
    fn import_str(
        &self,
        raw: &str,
        format: Option<SettingsFormat>,
        only_sections: Option<&[String]>,
        replace_all: bool,
    ) -> Result<ImportReport>;
    fn import_theme_str(
        &self,
        raw: &str,
        format: Option<SettingsFormat>,
        replace_theme: bool,
    ) -> Result<ImportReport>;
}

impl<T: PreferenceRepository + ?Sized> KvPreferenceStore for T {
    fn get(&self, namespace: &str, key: &str) -> Result<Option<String>> {
        PreferenceRepository::get(self, namespace, key)
    }

    fn set(&self, namespace: &str, key: &str, value: &str) -> Result<()> {
        PreferenceRepository::set(self, namespace, key, value)
    }

    fn delete(&self, namespace: &str, key: &str) -> Result<bool> {
        PreferenceRepository::delete(self, namespace, key)
    }

    fn list_namespace(&self, namespace: &str) -> Result<BTreeMap<String, String>> {
        PreferenceRepository::list_namespace(self, namespace)
    }

    fn keybindings(&self) -> Result<BTreeMap<String, String>> {
        PreferenceRepository::keybindings(self)
    }

    fn set_keybinding(&self, action: &str, binding: &str) -> Result<()> {
        PreferenceRepository::set_keybinding(self, action, binding)
    }

    fn remove_keybinding(&self, action: &str) -> Result<bool> {
        PreferenceRepository::remove_keybinding(self, action)
    }

    fn clear_keybindings(&self) -> Result<usize> {
        PreferenceRepository::clear_keybindings(self)
    }

    fn theme(&self) -> Result<Option<String>> {
        PreferenceRepository::theme(self)
    }

    fn set_theme(&self, name: &str) -> Result<()> {
        PreferenceRepository::set_theme(self, name)
    }

    fn theme_prefs(&self) -> Result<BTreeMap<String, String>> {
        PreferenceRepository::theme_prefs(self)
    }

    fn set_theme_pref(&self, key: &str, value: &str) -> Result<()> {
        PreferenceRepository::set_theme_pref(self, key, value)
    }

    fn set_theme_color_override(&self, token: &str, value: Option<&str>) -> Result<()> {
        PreferenceRepository::set_theme_color_override(self, token, value)
    }

    fn clear_theme_prefs(&self) -> Result<usize> {
        PreferenceRepository::clear_theme_prefs(self)
    }

    fn ui_prefs(&self) -> Result<BTreeMap<String, String>> {
        PreferenceRepository::ui_prefs(self)
    }

    fn set_ui_pref(&self, key: &str, value: &str) -> Result<()> {
        PreferenceRepository::set_ui_pref(self, key, value)
    }

    fn clear_ui_prefs(&self) -> Result<usize> {
        PreferenceRepository::clear_ui_prefs(self)
    }

    fn chrome_visibility(&self) -> Result<ChromeVisibilityPrefs> {
        PreferenceRepository::chrome_visibility(self)
    }

    fn set_chrome_visibility(&self, prefs: &ChromeVisibilityPrefs) -> Result<()> {
        PreferenceRepository::set_chrome_visibility(self, prefs)
    }

    fn clear_chrome_visibility(&self) -> Result<usize> {
        PreferenceRepository::clear_chrome_visibility(self)
    }

    fn keymap_profile(&self) -> Result<Option<String>> {
        PreferenceRepository::keymap_profile(self)
    }

    fn set_keymap_profile(&self, profile: Option<&str>) -> Result<()> {
        PreferenceRepository::set_keymap_profile(self, profile)
    }

    fn bang_interactive_shell(&self) -> Result<bool> {
        PreferenceRepository::bang_interactive_shell(self)
    }

    fn set_bang_interactive_shell(&self, interactive: bool) -> Result<()> {
        PreferenceRepository::set_bang_interactive_shell(self, interactive)
    }

    fn bang_shell_rc(&self) -> Result<Option<String>> {
        PreferenceRepository::bang_shell_rc(self)
    }

    fn set_bang_shell_rc(&self, rc_path: Option<&str>) -> Result<()> {
        PreferenceRepository::set_bang_shell_rc(self, rc_path)
    }

    fn tool_approval_policy(&self) -> Result<String> {
        PreferenceRepository::tool_approval_policy(self)
    }

    fn set_tool_approval_policy(&self, policy: &str) -> Result<()> {
        PreferenceRepository::set_tool_approval_policy(self, policy)
    }
}

impl<T: PreferenceRepository + ?Sized> ProfileRepository for T {
    fn list_profiles(&self) -> Result<Vec<ProfileConfig>> {
        PreferenceRepository::list_profiles(self)
    }

    fn list_profile_summaries(&self) -> Result<Vec<ProfileSummary>> {
        PreferenceRepository::list_profile_summaries(self)
    }

    fn get_profile(&self, name: &str) -> Result<Option<ProfileConfig>> {
        PreferenceRepository::get_profile(self, name)
    }

    fn upsert_profile(&self, profile: &ProfileConfig) -> Result<()> {
        PreferenceRepository::upsert_profile(self, profile)
    }

    fn delete_profile(&self, name: &str) -> Result<bool> {
        PreferenceRepository::delete_profile(self, name)
    }

    fn default_profile(&self) -> Result<String> {
        PreferenceRepository::default_profile(self)
    }

    fn set_default_profile(&self, name: &str) -> Result<()> {
        PreferenceRepository::set_default_profile(self, name)
    }
}

impl<T: PreferenceRepository + ?Sized> SettingsTransferPort for T {
    fn export_snapshot(&self, only_sections: Option<&[String]>) -> Result<SettingsSnapshot> {
        PreferenceRepository::export_snapshot(self, only_sections)
    }

    fn export_string(
        &self,
        format: SettingsFormat,
        only_sections: Option<&[String]>,
    ) -> Result<String> {
        PreferenceRepository::export_string(self, format, only_sections)
    }

    fn import_patch(
        &self,
        patch: &SettingsPatch,
        only_sections: Option<&[String]>,
        replace_all: bool,
    ) -> Result<ImportReport> {
        PreferenceRepository::import_patch(self, patch, only_sections, replace_all)
    }

    fn import_str(
        &self,
        raw: &str,
        format: Option<SettingsFormat>,
        only_sections: Option<&[String]>,
        replace_all: bool,
    ) -> Result<ImportReport> {
        PreferenceRepository::import_str(self, raw, format, only_sections, replace_all)
    }

    fn import_theme_str(
        &self,
        raw: &str,
        format: Option<SettingsFormat>,
        replace_theme: bool,
    ) -> Result<ImportReport> {
        PreferenceRepository::import_theme_str(self, raw, format, replace_theme)
    }
}

/// Outbound codec port for encoding and decoding serialized settings formats.
pub trait SettingsCodec: Send + Sync {
    fn format(&self) -> SettingsFormat;
    fn format_name(&self) -> &'static str;
    fn encode(&self, snapshot: &SettingsSnapshot) -> Result<String>;
    fn encode_section(&self, section: &str, entries: &BTreeMap<String, String>) -> Result<String>;
    fn decode(&self, raw: &str) -> Result<SettingsPatch>;
    fn decode_theme(&self, raw: &str) -> Result<SettingsPatch>;
}
