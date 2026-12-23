use crate::app::{App, AppAction};

use super::dispatch::RunnerLocalEvent;

pub(super) fn try_handle_snapshot_local_event(
    app: &mut App,
    event: RunnerLocalEvent,
) -> Option<RunnerLocalEvent> {
    match event {
        RunnerLocalEvent::SnapshotsLoaded {
            thread_id,
            snapshots,
        } => {
            app.apply_snapshots_loaded(&thread_id, snapshots);
            if app.interaction.status_notice.as_deref() == Some("Refreshing snapshots...") {
                app.clear_status_notice();
            }
            None
        }
        RunnerLocalEvent::SnapshotCreated(snapshot) => {
            let label = snapshot.label.clone();
            app.apply_snapshot_created(*snapshot);
            let msg = match label.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                Some(lbl) => format!("✓ Saved checkpoint: {lbl}"),
                None => "✓ Saved checkpoint".to_string(),
            };
            app.set_positive_toast(msg);
            None
        }
        RunnerLocalEvent::SnapshotDiffLoaded { diff, request_id } => {
            app.apply_snapshot_diff_loaded_for_request(*diff, Some(request_id));
            None
        }
        RunnerLocalEvent::SnapshotDiffFailed {
            snapshot_id,
            compare_to,
            request_id,
            err,
        } => {
            app.apply_snapshot_diff_failed_for_request(
                snapshot_id,
                compare_to,
                Some(request_id),
                &err,
            );
            None
        }
        RunnerLocalEvent::SnapshotRewoundAndForked(result) => {
            let new_tid = result.thread_id.to_string();
            let title = result.title.clone();
            app.exit_snapshots_timeline();
            app.exit_trace_inspector();
            if app.thread_store.threads.iter().any(|t| t.id == new_tid)
                && app.thread_store.active_thread_id != new_tid
            {
                app.switch_thread(&new_tid);
            }
            app.pending_actions.push_back(AppAction::ListSnapshots {
                thread_id: new_tid,
            });
            app.set_positive_toast(format!("✓ Forked from snapshot -> {title}"));
            None
        }
        RunnerLocalEvent::SnapshotRestored(result) => {
            let tid = result.snapshot.thread_id.to_string();
            let summary = result.summary.clone();
            if let Some(safety) = result.safety_snapshot {
                app.apply_snapshot_created(safety);
            }
            app.invalidate_snapshots_diff_after_restore(&tid);
            app.pending_actions.push_back(AppAction::ListSnapshots {
                thread_id: tid,
            });
            app.set_positive_toast(summary);
            None
        }
        RunnerLocalEvent::SnapshotPinUpdated {
            thread_id,
            snapshot_id,
            pinned,
        } => {
            app.apply_snapshot_pin_updated(&thread_id, snapshot_id, pinned);
            let msg = if pinned {
                "Checkpoint pinned"
            } else {
                "Checkpoint unpinned"
            };
            app.set_positive_toast(msg);
            None
        }
        other => Some(other),
    }
}
