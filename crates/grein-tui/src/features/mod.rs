pub mod host;
pub mod keybinds;
pub mod side_question;
pub mod snapshots;
pub mod spi;
pub mod trace_inspector;

#[cfg(test)]
mod tests_side_question;
#[cfg(test)]
mod tests_snapshots_feature;
#[cfg(test)]
mod tests_spi;
#[cfg(test)]
mod tests_trace_inspector_feature;

pub use host::{FeatureHost, FeatureRegistrationError, FeatureRegistry};
pub use keybinds::{
    assert_clean_defaults, core_reserved_chords, detect_scoped_conflicts, normalize_chord,
    verify_descriptor_collisions, verify_no_default_collisions, CoreReservedChord,
    ScopedKeybindConflict,
};
pub use side_question::{SideQuestionFeature, SIDE_QUESTION_DESCRIPTOR};
pub use snapshots::{SnapshotsFeature, SNAPSHOTS_DESCRIPTOR};
pub use spi::{
    FeatureCommandSpec, FeatureDescriptor, FeatureEventOutcome, FeatureId, FeatureKeybindSpec,
    FeatureKind, HostEffect, HostView, KeyScope, ModalFeatureComponent, NoticeKind,
    StageFeatureComponent,
};
pub use trace_inspector::{TraceInspectorFeature, TRACE_INSPECTOR_DESCRIPTOR};
