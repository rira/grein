pub mod linux;
pub mod macos;

pub use linux::LinuxKeymapProvider;
pub use macos::MacOsKeymapProvider;

use crate::keymap::{BindableAction, KeyChord, KeymapPreset, KeymapProfileProvider};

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
