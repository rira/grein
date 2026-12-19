use async_trait::async_trait;
use grein_core::model::SnapshotId;
use grein_core::port::dto::{
    CreateSnapshotRequest, RestoreSnapshotRequest, RestoreSnapshotResult, RewindAndForkRequest,
    RewindAndForkResult, SnapshotDiffSummary, WorkspaceSnapshot,
};
use serde::Deserialize;
use serde_json::json;

use super::ports::SnapshotUseCasePort;
use super::socket_client::UnixSocketEngineClient;
use super::types::EngineError;

#[derive(Deserialize)]
struct PinSnapshotResponse {
    pinned: bool,
}

#[async_trait]
impl SnapshotUseCasePort for UnixSocketEngineClient {
    async fn list_snapshots(
        &self,
        thread_id: Option<&str>,
    ) -> Result<Vec<WorkspaceSnapshot>, EngineError> {
        let params = match thread_id {
            Some(id) => json!({ "thread_id": id }),
            None => json!({}),
        };
        self.call_dedicated_typed("session.list_snapshots", params)
            .await
    }

    async fn create_snapshot(
        &self,
        req: CreateSnapshotRequest,
    ) -> Result<WorkspaceSnapshot, EngineError> {
        let params = serde_json::to_value(&req)
            .map_err(|e| EngineError::Protocol(format!("serialize create_snapshot: {e}")))?;
        self.call_dedicated_typed("session.create_snapshot", params)
            .await
    }

    async fn snapshot_diff(
        &self,
        snapshot_id: &SnapshotId,
        compare_to: Option<&SnapshotId>,
    ) -> Result<SnapshotDiffSummary, EngineError> {
        self.call_dedicated_typed(
            "session.snapshot_diff",
            json!({
                "snapshot_id": snapshot_id,
                "compare_to": compare_to,
            }),
        )
        .await
    }

    async fn rewind_and_fork_snapshot(
        &self,
        req: RewindAndForkRequest,
    ) -> Result<RewindAndForkResult, EngineError> {
        let params = serde_json::to_value(&req).map_err(|e| {
            EngineError::Protocol(format!("serialize rewind_and_fork_snapshot: {e}"))
        })?;
        self.call_dedicated_typed("session.rewind_and_fork_snapshot", params)
            .await
    }

    async fn restore_snapshot(
        &self,
        req: RestoreSnapshotRequest,
    ) -> Result<RestoreSnapshotResult, EngineError> {
        let params = serde_json::to_value(&req)
            .map_err(|e| EngineError::Protocol(format!("serialize restore_snapshot: {e}")))?;
        self.call_dedicated_typed("session.restore_snapshot", params)
            .await
    }

    async fn set_snapshot_pinned(
        &self,
        snapshot_id: SnapshotId,
        pinned: bool,
    ) -> Result<bool, EngineError> {
        let resp: PinSnapshotResponse = self
            .call_dedicated_typed(
                "snapshots.pin",
                json!({
                    "snapshot_id": snapshot_id,
                    "pinned": pinned,
                }),
            )
            .await?;
        Ok(resp.pinned)
    }
}
