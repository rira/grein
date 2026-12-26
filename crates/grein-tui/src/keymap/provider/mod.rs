pub mod linux;
pub mod macos;

pub use linux::LinuxKeymapProvider;
pub use macos::MacOsKeymapProvider;

use crate::keymap::{
    BindableAction, KeyChord, Keymap, KeymapPrefs, KeymapPreset, KeymapProfileProvider,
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
        Self::from_prefs_with_resolver(prefs, default_preset, |preset| {
            resolve_provider(Some(preset.as_str()))
        })
    }

    pub fn apply_keymap_command(&mut self, rest: &str) -> Result<Option<KeymapPreset>, String> {
        self.apply_keymap_command_with_resolver(rest, |preset| {
            resolve_provider(Some(preset.as_str()))
        })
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
