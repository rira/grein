pub mod linux;
pub mod macos;

pub use linux::LinuxKeymapProvider;
pub use macos::MacOsKeymapProvider;

use std::str::FromStr;

use crate::keymap::{
    BindableAction, KeyChord, Keymap, KeymapPrefs, KeymapPreset, KeymapProfileProvider,
    PRESET_PREF_KEY,
};

pub(super) fn standard_default_bindings() -> Vec<(BindableAction, Vec<KeyChord>)> {
    BindableAction::all()
        .iter()
        .filter_map(|&action| {
            let chords = action.default_chords();
            if chords.is_empty() {
                None
            } else {
                Some((action, chords))
            }
        })
        .collect()
}

#[cfg(target_os = "macos")]
fn default_platform_provider() -> Box<dyn KeymapProfileProvider> {
    Box::new(MacOsKeymapProvider)
}

#[cfg(not(target_os = "macos"))]
fn default_platform_provider() -> Box<dyn KeymapProfileProvider> {
    Box::new(LinuxKeymapProvider)
}

pub(crate) fn default_platform_preset() -> KeymapPreset {
    default_platform_provider().preset_kind()
}

pub fn resolve_provider(profile: Option<&str>) -> Box<dyn KeymapProfileProvider> {
    let Some(raw) = profile else {
        return default_platform_provider();
    };
    match raw.trim().to_ascii_lowercase().as_str() {
        "" | "auto" => default_platform_provider(),
        "macos" | "mac" | "leader" => Box::new(MacOsKeymapProvider),
        "linux" | "standard" | "default" => Box::new(LinuxKeymapProvider),
        _ => default_platform_provider(),
    }
}

pub fn available_providers() -> Vec<Box<dyn KeymapProfileProvider>> {
    vec![Box::new(LinuxKeymapProvider), Box::new(MacOsKeymapProvider)]
}

impl KeymapPreset {
    pub fn platform_default() -> Self {
        default_platform_preset()
    }
}

impl Default for Keymap {
    fn default() -> Self {
        Self::with_preset(KeymapPreset::Standard)
    }
}

impl Keymap {
    pub fn with_preset(preset: KeymapPreset) -> Self {
        let resolved = resolve_provider(Some(preset.as_str()));
        Self::from_provider(&*resolved)
    }

    pub fn set_preset(&mut self, preset: KeymapPreset) {
        let resolved = resolve_provider(Some(preset.as_str()));
        *self = self.with_provider_preserving_custom(&*resolved);
    }

    pub fn from_prefs<P: KeymapPrefs + ?Sized>(prefs: &P) -> Self {
        Self::from_prefs_with_default(prefs, KeymapPreset::Standard)
    }

    pub fn from_prefs_with_default<P: KeymapPrefs + ?Sized>(
        prefs: &P,
        default_preset: KeymapPreset,
    ) -> Self {
        let entries = prefs.collect_prefs();
        let mut preset = default_preset;
        for &(key, val) in &entries {
            if key.eq_ignore_ascii_case(PRESET_PREF_KEY) {
                if let Ok(parsed) = KeymapPreset::from_str(val) {
                    preset = parsed;
                }
            }
        }
        let mut keymap = Self::with_preset(preset);
        for (action_name, spec) in entries {
            if let Some(action) = BindableAction::from_str(action_name) {
                let _ = keymap.bind(action, spec);
            }
        }
        keymap
    }

    pub fn apply_keymap_command(&mut self, rest: &str) -> Result<Option<KeymapPreset>, String> {
        let trimmed = rest.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        let preset = KeymapPreset::from_str(trimmed)?;
        self.set_preset(preset);
        Ok(Some(preset))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn platform_default_provider_matches_target_os() {
        let expected_id = if cfg!(target_os = "macos") {
            "macos"
        } else {
            "linux"
        };
        assert_eq!(default_platform_provider().id(), expected_id);
        assert_eq!(resolve_provider(None).id(), expected_id);
        assert_eq!(resolve_provider(Some("auto")).id(), expected_id);
    }
}
