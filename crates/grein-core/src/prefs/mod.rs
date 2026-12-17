mod helpers;
mod json;
mod policy;
mod profiles;
mod store;
mod toml;

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use crate::error::{CoreError, Result};
use crate::port::outbound::SettingsCodec;

pub use helpers::{normalize_tool_approval_policy_lossy, validate_tool_approval_policy};
pub use json::JsonSettingsCodec;
pub use policy::validate_theme_color_override;
pub use store::{default_prefs_db_path, resolve_prefs_db_path_from_env, UserPrefsStore};
pub use toml::TomlSettingsCodec;

pub(super) const THEME_NAMESPACE: &str = "theme";
pub(super) const SETTINGS_VERSION: u32 = 1;

fn default_true() -> bool {
    true
}

pub(super) fn parse_bool_lossy(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => Some(true),
        "false" | "0" | "no" | "off" => Some(false),
        _ => None,
    }
}

type ChromeFieldAccessor = (
    &'static str,
    fn(&ChromeVisibilityPrefs) -> bool,
    fn(&mut ChromeVisibilityPrefs) -> &mut bool,
);

const CHROME_VISIBILITY_FIELDS: &[ChromeFieldAccessor] = &[
    (
        "compact_hints",
        |p| p.compact_hints,
        |p| &mut p.compact_hints,
    ),
    (
        "show_git_branch",
        |p| p.show_git_branch,
        |p| &mut p.show_git_branch,
    ),
    (
        "show_provider",
        |p| p.show_provider,
        |p| &mut p.show_provider,
    ),
    ("show_mode", |p| p.show_mode, |p| &mut p.show_mode),
    ("show_model", |p| p.show_model, |p| &mut p.show_model),
    ("show_effort", |p| p.show_effort, |p| &mut p.show_effort),
    (
        "show_context_usage",
        |p| p.show_context_usage,
        |p| &mut p.show_context_usage,
    ),
    (
        "show_footer_subagents",
        |p| p.show_footer_subagents,
        |p| &mut p.show_footer_subagents,
    ),
    (
        "show_subagents",
        |p| p.show_subagents,
        |p| &mut p.show_subagents,
    ),
    (
        "hide_zero_subagents",
        |p| p.hide_zero_subagents,
        |p| &mut p.hide_zero_subagents,
    ),
    (
        "header_show_project",
        |p| p.header_show_project,
        |p| &mut p.header_show_project,
    ),
    (
        "header_show_branch",
        |p| p.header_show_branch,
        |p| &mut p.header_show_branch,
    ),
    (
        "header_show_model_mode",
        |p| p.header_show_model_mode,
        |p| &mut p.header_show_model_mode,
    ),
    (
        "show_turn_receipts",
        |p| p.show_turn_receipts,
        |p| &mut p.show_turn_receipts,
    ),
];

/// Visibility toggles for status bar and header chrome elements.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChromeVisibilityPrefs {
    #[serde(default = "default_true")]
    pub compact_hints: bool,
    #[serde(default = "default_true")]
    pub show_git_branch: bool,
    #[serde(default = "default_true")]
    pub show_provider: bool,
    #[serde(default = "default_true")]
    pub show_mode: bool,
    #[serde(default = "default_true")]
    pub show_model: bool,
    #[serde(default = "default_true")]
    pub show_effort: bool,
    #[serde(default = "default_true")]
    pub show_context_usage: bool,
    #[serde(default = "default_true")]
    pub show_footer_subagents: bool,
    #[serde(default)]
    pub show_subagents: bool,
    #[serde(default)]
    pub hide_zero_subagents: bool,
    #[serde(default = "default_true")]
    pub header_show_project: bool,
    #[serde(default)]
    pub header_show_branch: bool,
    #[serde(default)]
    pub header_show_model_mode: bool,
    #[serde(default = "default_true")]
    pub show_turn_receipts: bool,
}

impl Default for ChromeVisibilityPrefs {
    fn default() -> Self {
        Self {
            compact_hints: true,
            show_git_branch: true,
            show_provider: true,
            show_mode: true,
            show_model: true,
            show_effort: true,
            show_context_usage: true,
            show_footer_subagents: true,
            show_subagents: false,
            hide_zero_subagents: false,
            header_show_project: true,
            header_show_branch: false,
            header_show_model_mode: false,
            show_turn_receipts: true,
        }
    }
}

impl ChromeVisibilityPrefs {
    pub fn from_entries(entries: &BTreeMap<String, String>) -> Self {
        let mut prefs = Self::default();
        for &(key, _, slot) in CHROME_VISIBILITY_FIELDS {
            if let Some(val) = entries.get(key).and_then(|raw| parse_bool_lossy(raw)) {
                *slot(&mut prefs) = val;
            }
        }
        prefs
    }

    pub fn to_entries(&self) -> BTreeMap<String, String> {
        let mut entries = BTreeMap::new();
        for &(key, getter, _) in CHROME_VISIBILITY_FIELDS {
            entries.insert(
                key.to_string(),
                if getter(self) { "true" } else { "false" }.to_string(),
            );
        }
        entries
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SettingsFormat {
    Toml,
    Json,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettingsSnapshot {
    pub version: u32,
    pub preferences: BTreeMap<String, BTreeMap<String, String>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SectionPatch {
    ResetToDefault,
    Entries(BTreeMap<String, Option<String>>),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SettingsPatch {
    pub version: u32,
    pub preferences: BTreeMap<String, SectionPatch>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportReport {
    pub updated: usize,
    pub reset_keys: usize,
    pub reset_sections: usize,
}

pub fn codec_for(format: SettingsFormat) -> &'static dyn SettingsCodec {
    static TOML: TomlSettingsCodec = TomlSettingsCodec;
    static JSON: JsonSettingsCodec = JsonSettingsCodec;
    match format {
        SettingsFormat::Toml => &TOML,
        SettingsFormat::Json => &JSON,
    }
}

pub(super) fn normalize_section_name(section: &str) -> Result<&str> {
    let trimmed = section.trim();
    if trimmed.is_empty() {
        return Err(CoreError::SyncError(
            "section name cannot be empty".to_string(),
        ));
    }
    Ok(trimmed)
}
