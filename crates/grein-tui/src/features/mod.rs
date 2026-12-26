mod builtins;
pub mod control_tower;
pub mod host;
pub mod keybinds;
pub mod race;
pub mod side_question;
pub mod snapshots;
mod snapshots_feature;
pub mod spi;
pub mod trace_inspector;

#[cfg(test)]
mod tests_control_tower_feature;
#[cfg(test)]
mod tests_race_feature;
#[cfg(test)]
mod tests_side_question;
#[cfg(test)]
mod tests_snapshots_feature;
#[cfg(test)]
mod tests_spi;
#[cfg(test)]
mod tests_trace_inspector_feature;

pub use control_tower::{ControlTowerFeature, CONTROL_TOWER_DESCRIPTOR};
pub use host::{FeatureHost, FeatureRegistrationError, FeatureRegistry};
#[cfg(test)]
pub use keybinds::assert_clean_defaults;
pub use keybinds::{
    core_reserved_chords, detect_scoped_conflicts, log_descriptor_collisions, normalize_chord,
    verify_descriptor_collisions, verify_no_default_collisions, CoreReservedChord,
    ScopedKeybindConflict,
};
pub use race::{RaceFeature, RACE_DESCRIPTOR};
pub use side_question::{SideQuestionFeature, SIDE_QUESTION_DESCRIPTOR};
pub use snapshots::SNAPSHOTS_DESCRIPTOR;
pub use snapshots_feature::SnapshotsFeature;
pub use spi::{
    FeatureCommandSpec, FeatureDescriptor, FeatureEventOutcome, FeatureId, FeatureKeybindSpec,
    FeatureKind, HostEffect, HostView, KeyScope, ModalFeatureComponent, NoticeKind,
    StageFeatureComponent,
};
pub use trace_inspector::{TraceInspectorFeature, TRACE_INSPECTOR_DESCRIPTOR};
