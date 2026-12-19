use std::sync::atomic::Ordering;

use grein_tui::engine_port::{
    CreateSnapshotRequest, HydratedThread, RestoreSnapshotRequest, RestoreSnapshotResult,
    RewindAndForkRequest, RewindAndForkResult, SnapshotDiffSummary, SnapshotId, TuiEngineEvent,
    WorkspaceSnapshot,
};

use super::tui_to_engine::{is_unsupported_engine_error, EngineClientPort};
use crate::engine::GreinEngine;

impl<E: GreinEngine> EngineClientPort<E> {
    pub(super) async fn list_snapshots_impl(
        &self,
        thread_id: Option<&str>,
    ) -> Result<Vec<WorkspaceSnapshot>, String> {
        match self.client.list_snapshots(thread_id).await {
            Ok(snapshots) => Ok(snapshots),
            Err(err) if is_unsupported_engine_error(&err) => Ok(Vec::new()),
            Err(err) => Err(err.to_string()),
        }
    }

    pub(super) async fn create_snapshot_impl(
        &self,
        req: CreateSnapshotRequest,
    ) -> Result<WorkspaceSnapshot, String> {
        let snapshot = self
            .client
            .create_snapshot(req)
            .await
            .map_err(|e| e.to_string())?;
        if !self.has_live_stream.load(Ordering::SeqCst) {
            self.emit(TuiEngineEvent::SnapshotCreated {
                snapshot: Box::new(snapshot.clone()),
            });
        }
        Ok(snapshot)
    }

    pub(super) async fn snapshot_diff_impl(
        &self,
        snapshot_id: &SnapshotId,
        compare_to: Option<&SnapshotId>,
    ) -> Result<SnapshotDiffSummary, String> {
        self.client
            .snapshot_diff(snapshot_id, compare_to)
            .await
            .map_err(|e| e.to_string())
    }

    pub(super) async fn rewind_and_fork_snapshot_impl(
        &self,
        req: RewindAndForkRequest,
    ) -> Result<RewindAndForkResult, String> {
        let result = self
            .client
            .rewind_and_fork_snapshot(req)
            .await
            .map_err(|e| e.to_string())?;
        if !self.has_live_stream.load(Ordering::SeqCst) {
            let thread_id = result.thread_id.0.to_string();
            self.emit(TuiEngineEvent::ThreadCreated {
                thread: HydratedThread {
                    id: thread_id,
                    title: result.title.clone(),
                    turns: Vec::new(),
                    ..HydratedThread::default()
                },
            });
            let _ = self.fetch_and_emit_thread_metadata().await;
        }
        Ok(result)
    }

    pub(super) async fn restore_snapshot_impl(
        &self,
        req: RestoreSnapshotRequest,
    ) -> Result<RestoreSnapshotResult, String> {
        let result = self
            .client
            .restore_snapshot(req)
            .await
            .map_err(|e| e.to_string())?;
        if !self.has_live_stream.load(Ordering::SeqCst) {
            if let Some(safety) = result.safety_snapshot.as_ref() {
                self.emit(TuiEngineEvent::SnapshotCreated {
                    snapshot: Box::new(safety.clone()),
                });
            }
            if result.conversation_restored {
                let thread_id = result.snapshot.thread_id.0.to_string();
                if let Ok(turns) = self.load_hydrated_turns(&thread_id).await {
                    self.emit(TuiEngineEvent::ThreadTranscriptUpdated { thread_id, turns });
                }
            }
            let _ = self.fetch_and_emit_thread_metadata().await;
        }
        Ok(result)
    }
}
