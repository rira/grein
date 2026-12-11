use std::collections::BTreeMap;

use crate::error::Result;
use crate::port::outbound::PreferenceRepository;
use crate::prefs::{
    ChromeVisibilityPrefs, ImportReport, SettingsFormat, SettingsPatch, SettingsSnapshot,
};
use crate::profiles::{ProfileConfig, ProfileSummary};

use super::UserPrefsStore;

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
