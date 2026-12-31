mod helpers;
mod json;
mod policy;
#[cfg(test)]
mod settings_schema_test;
mod store;
mod toml;

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use crate::error::{CoreError, Result};
use crate::port::outbound::SettingsCodec;

pub use helpers::{normalize_tool_approval_policy_lossy, validate_tool_approval_policy};
pub use json::JsonSettingsCodec;
pub use policy::{
    validate_theme_color_override, WORKSPACE_NAMESPACE, WORKSPACE_WORKTREE_ROOTS_NAMESPACE,
    WORKTREE_ROOT_KEY,
};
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
        return Err(CoreError::Validation(
            "section name cannot be empty".to_string(),
        ));
    }
    Ok(trimmed)
}

pub const DISABLED_STAGE_VIEWS_KEY: &str = "disabled_stage_views";

fn normalize_stage_view_slugs<I, S>(iter: I) -> Vec<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut normalized = Vec::new();
    for item in iter {
        for part in item.as_ref().split(',') {
            let slug = part.trim().to_ascii_lowercase();
            if !slug.is_empty() && !normalized.contains(&slug) {
                normalized.push(slug);
            }
        }
    }
    normalized
}

fn deserialize_normalized_stage_views<'de, D>(
    deserializer: D,
) -> std::result::Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = Vec::<String>::deserialize(deserializer)?;
    Ok(normalize_stage_view_slugs(raw))
}

/// Stage view visibility preferences stored under the `ui` namespace.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageViewPrefs {
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "deserialize_normalized_stage_views"
    )]
    pub disabled_stage_views: Vec<String>,
}

impl StageViewPrefs {
    pub fn from_entries(entries: &BTreeMap<String, String>) -> Self {
        let Some(raw) = entries.get(DISABLED_STAGE_VIEWS_KEY) else {
            return Self::default();
        };
        Self::from_raw(raw)
    }

    pub fn from_raw(raw: &str) -> Self {
        Self {
            disabled_stage_views: normalize_stage_view_slugs([raw]),
        }
    }

    pub fn to_value(&self) -> String {
        self.disabled_stage_views.join(",")
    }

    pub fn is_enabled(&self, view: &str) -> bool {
        let normalized = view.trim().to_ascii_lowercase();
        if normalized.is_empty() {
            return true;
        }
        !self.disabled_stage_views.iter().any(|entry| {
            entry
                .split(',')
                .any(|part| part.trim().eq_ignore_ascii_case(&normalized))
        })
    }

    pub fn set_enabled(&mut self, view: &str, enabled: bool) {
        let targets = normalize_stage_view_slugs([view]);
        if targets.is_empty() {
            return;
        }
        let mut updated =
            normalize_stage_view_slugs(std::mem::take(&mut self.disabled_stage_views));
        if enabled {
            updated.retain(|entry| !targets.contains(entry));
        } else {
            for target in targets {
                if !updated.contains(&target) {
                    updated.push(target);
                }
            }
        }
        self.disabled_stage_views = updated;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stage_view_prefs_roundtrips_and_toggles_cleanly() {
        let mut entries = BTreeMap::new();
        assert!(StageViewPrefs::from_entries(&entries)
            .disabled_stage_views
            .is_empty());

        entries.insert(
            DISABLED_STAGE_VIEWS_KEY.to_string(),
            " Diff , traces , diff , ".to_string(),
        );
        let mut prefs = StageViewPrefs::from_entries(&entries);
        assert_eq!(prefs.disabled_stage_views, vec!["diff", "traces"]);
        assert!(!prefs.is_enabled("DIFF"));
        assert!(!prefs.is_enabled("traces"));
        assert!(prefs.is_enabled("files"));
        assert!(prefs.is_enabled(""));
        assert!(prefs.is_enabled("   "));

        prefs.set_enabled("diff", true);
        prefs.set_enabled("files", false);
        assert_eq!(prefs.to_value(), "traces,files");

        let json = serde_json::to_string(&prefs).expect("serialize StageViewPrefs");
        let decoded: StageViewPrefs =
            serde_json::from_str(&json).expect("deserialize StageViewPrefs");
        assert_eq!(decoded, prefs);

        let empty_json =
            serde_json::to_string(&StageViewPrefs::default()).expect("serialize empty");
        assert_eq!(empty_json, "{}");
    }

    #[test]
    fn stage_view_prefs_normalizes_json_comma_inputs_and_unnormalized_fields() {
        let decoded: StageViewPrefs =
            serde_json::from_str(r#"{"disabled_stage_views":["Diff"," tower ","DIFF",""]}"#)
                .expect("deserialize mixed-case StageViewPrefs");
        assert_eq!(decoded.disabled_stage_views, vec!["diff", "tower"]);
        assert!(!decoded.is_enabled(" Diff "));
        assert!(!decoded.is_enabled("TOWER"));

        let mut prefs = StageViewPrefs {
            disabled_stage_views: vec![" Legacy ".to_string(), "".to_string()],
        };
        assert!(!prefs.is_enabled("legacy"));
        assert!(prefs.is_enabled(""));

        prefs.set_enabled("a,b", false);
        assert_eq!(prefs.disabled_stage_views, vec!["legacy", "a", "b"]);
        assert!(!prefs.is_enabled("a"));
        assert!(!prefs.is_enabled("b"));

        prefs.set_enabled(" A , legacy ", true);
        assert_eq!(prefs.disabled_stage_views, vec!["b"]);
        assert!(prefs.is_enabled("a"));
        assert!(prefs.is_enabled("legacy"));
        assert!(!prefs.is_enabled("b"));
    }
}
