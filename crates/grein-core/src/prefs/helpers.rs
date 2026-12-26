use super::SettingsFormat;
use crate::error::{CoreError, Result};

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
        Err(CoreError::Validation(
            "tool_approval_policy cannot be empty; expected 'safe', 'ask', or 'auto'".to_string(),
        ))
    } else {
        Err(CoreError::Validation(format!(
            "invalid tool_approval_policy '{trimmed}'; expected 'safe', 'ask', or 'auto'"
        )))
    }
}

pub(super) fn validate_mouse_capture(raw: &str) -> Result<&'static str> {
    let trimmed = raw.trim();
    match super::parse_bool_lossy(trimmed) {
        Some(true) => Ok("true"),
        Some(false) => Ok("false"),
        None if trimmed.is_empty() => Err(CoreError::Validation(
            "mouse_capture cannot be empty; expected 'true' or 'false'".to_string(),
        )),
        None => Err(CoreError::Validation(format!(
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
                Err(CoreError::Validation(
                    "keymap_profile cannot be empty; expected 'macos', 'linux', or 'auto'"
                        .to_string(),
                ))
            } else {
                Err(CoreError::Validation(format!(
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
