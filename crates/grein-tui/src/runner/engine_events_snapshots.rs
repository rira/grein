use grein_core::{SnapshotId, WorkspaceSnapshot};

use crate::app::App;

pub(super) fn on_snapshot_created(app: &mut App, snapshot: WorkspaceSnapshot) {
    app.apply_snapshot_created(snapshot);
}

pub(super) fn on_snapshot_pruned(app: &mut App, thread_id: &str, snapshot_ids: &[SnapshotId]) {
    app.apply_snapshots_pruned(thread_id, snapshot_ids);
}

pub(super) fn on_thread_deleted(app: &mut App, thread_id: &str) {
    app.interaction.thread_snapshots.remove(thread_id);
    if app
        .interaction
        .snapshots_timeline
        .as_ref()
        .is_some_and(|tl| tl.thread_id == thread_id)
    {
        app.reset_snapshots_timeline_state();
    }
}
