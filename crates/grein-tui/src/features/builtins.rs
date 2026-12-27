use super::host::FeatureHost;

impl FeatureHost {
    pub fn with_pilot_features() -> Self {
        let mut host = Self::new();
        if let Err(err) =
            host.register_modal(Box::new(super::side_question::SideQuestionFeature::new()))
        {
            tracing::error!(error = %err, "failed to register SideQuestionFeature");
        }
        if let Err(err) = host.register_stage(Box::new(super::snapshots::SnapshotsFeature::new())) {
            tracing::error!(error = %err, "failed to register SnapshotsFeature");
        }
        host
    }

    pub fn with_builtin_features() -> Self {
        let mut host = Self::with_pilot_features();
        if let Err(err) = host.register_stage(Box::new(super::race::RaceFeature::new())) {
            tracing::error!(error = %err, "failed to register RaceFeature");
        }
        if let Err(err) =
            host.register_stage(Box::new(super::control_tower::ControlTowerFeature::new()))
        {
            tracing::error!(error = %err, "failed to register ControlTowerFeature");
        }
        if let Err(err) = host.register_stage(Box::new(
            super::trace_inspector::TraceInspectorFeature::new(),
        )) {
            tracing::error!(error = %err, "failed to register TraceInspectorFeature");
        }
        host
    }
}
