use super::standard_default_bindings;
use crate::keymap::{BindableAction, KeyChord, KeymapPreset, KeymapProfileProvider};

#[derive(Debug, Default, Clone, Copy)]
pub struct MacOsKeymapProvider;

impl KeymapProfileProvider for MacOsKeymapProvider {
    fn id(&self) -> &'static str {
        "macos"
    }

    fn display_name(&self) -> &'static str {
        "macOS"
    }

    fn preset_kind(&self) -> KeymapPreset {
        KeymapPreset::MacOs
    }

    fn default_bindings(&self) -> Vec<(BindableAction, Vec<KeyChord>)> {
        standard_default_bindings()
    }
}
