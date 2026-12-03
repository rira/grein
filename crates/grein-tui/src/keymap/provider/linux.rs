use super::standard_default_bindings;
use crate::keymap::{BindableAction, KeyChord, KeymapPreset, KeymapProfileProvider};

#[derive(Debug, Default, Clone, Copy)]
pub struct LinuxKeymapProvider;

impl KeymapProfileProvider for LinuxKeymapProvider {
    fn id(&self) -> &'static str {
        "linux"
    }

    fn display_name(&self) -> &'static str {
        "Linux / Standard"
    }

    fn preset_kind(&self) -> KeymapPreset {
        KeymapPreset::Standard
    }

    fn default_bindings(&self) -> Vec<(BindableAction, Vec<KeyChord>)> {
        standard_default_bindings()
    }
}
