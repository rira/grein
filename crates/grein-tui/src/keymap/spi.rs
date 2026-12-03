use super::{BindableAction, KeyChord, KeymapPreset};

pub trait KeymapProfileProvider: Send + Sync {
    fn id(&self) -> &'static str;
    fn display_name(&self) -> &'static str;
    fn preset_kind(&self) -> KeymapPreset;
    fn default_bindings(&self) -> Vec<(BindableAction, Vec<KeyChord>)>;
}
