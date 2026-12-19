pub mod host;
pub mod keybinds;
pub mod spi;

#[cfg(test)]
mod tests_spi;

pub use host::{FeatureHost, FeatureRegistrationError, FeatureRegistry};
pub use keybinds::{
    assert_clean_defaults, core_reserved_chords, detect_scoped_conflicts, normalize_chord,
    verify_descriptor_collisions, verify_no_default_collisions, CoreReservedChord,
    ScopedKeybindConflict,
};
pub use spi::{
    FeatureCommandSpec, FeatureDescriptor, FeatureEventOutcome, FeatureId, FeatureKeybindSpec,
    FeatureKind, HostEffect, HostView, KeyScope, ModalFeatureComponent, NoticeKind,
    StageFeatureComponent,
};
