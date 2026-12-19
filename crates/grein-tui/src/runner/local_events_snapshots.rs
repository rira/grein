use crate::app::{App, AppAction};

use super::dispatch::RunnerLocalEvent;

pub(super) fn try_handle_snapshot_local_event(
    app: &mut App,
    event: RunnerLocalEvent,
) -> Result<(), RunnerLocalEvent> {
    match event {
        RunnerLocalEvent::SnapshotsLoaded {
            thread_id,
            snapshots,
        } => {
            app.apply_snapshots_loaded(&thread_id, snapshots);
            if app.interaction.status_notice.as_deref() == Some("Refreshing snapshots...") {
                app.clear_status_notice();
            }
            Ok(())
        }
        RunnerLocalEvent::SnapshotCreated(snapshot) => {
            let label = snapshot.label.clone();
            app.apply_snapshot_created(*snapshot);
            let msg = match label.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                Some(lbl) => format!("✓ Saved checkpoint: {lbl}"),
                None => "✓ Saved checkpoint".to_string(),
            };
            app.set_positive_toast(msg);
            Ok(())
        }
        RunnerLocalEvent::SnapshotDiffLoaded(diff) => {
            app.apply_snapshot_diff_loaded(*diff);
            Ok(())
        }
        RunnerLocalEvent::SnapshotDiffFailed { snapshot_id, err } => {
            app.apply_snapshot_diff_failed(snapshot_id, &err);
            Ok(())
        }
        RunnerLocalEvent::SnapshotRewoundAndForked(result) => {
            let new_tid = result.thread_id.to_string();
            let title = result.title.clone();
            app.reset_snapshots_timeline_state();
            app.reset_trace_inspector_state();
            if app.thread_store.threads.iter().any(|t| t.id == new_tid) {
                app.switch_thread(&new_tid);
            }
            app.pending_actions.push_back(AppAction::ListSnapshots {
                thread_id: new_tid,
            });
            app.set_positive_toast(format!("✓ Forked from snapshot -> {title}"));
            Ok(())
        }
        RunnerLocalEvent::SnapshotRestored(result) => {
            let tid = result.snapshot.thread_id.to_string();
            let summary = result.summary.clone();
            if let Some(safety) = result.safety_snapshot {
                app.apply_snapshot_created(safety);
            }
            app.pending_actions.push_back(AppAction::ListSnapshots {
                thread_id: tid,
            });
            app.set_positive_toast(summary);
            Ok(())
        }
        other => Err(other),
    }
}
