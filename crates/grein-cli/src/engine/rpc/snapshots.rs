use grein_core::model::SnapshotId;
use grein_core::port::dto::{CreateSnapshotRequest, RestoreSnapshotRequest, RewindAndForkRequest};
use serde::Deserialize;
use serde_json::{json, Value};

use super::super::ports::GreinEngine;
use super::super::types::EngineError;
use super::{parse_params, to_json};

#[derive(Deserialize)]
struct ListSnapshotsParams {
    #[serde(default)]
    thread_id: Option<String>,
}

#[derive(Deserialize)]
struct SnapshotDiffParams {
    snapshot_id: SnapshotId,
    #[serde(default)]
    compare_to: Option<SnapshotId>,
}

#[derive(Deserialize)]
struct PinSnapshotParams {
    snapshot_id: SnapshotId,
    pinned: bool,
}

pub(super) async fn route(
    engine: &dyn GreinEngine,
    method: &str,
    params: &Value,
) -> Result<Option<Value>, EngineError> {
    let value = match method {
        "session.list_snapshots" | "list_snapshots" => {
            let thread_id = if params.is_null() {
                None
            } else {
                let args: ListSnapshotsParams = parse_params(params)?;
                args.thread_id
            };
            to_json(&engine.list_snapshots(thread_id.as_deref()).await?)?
        }
        "session.create_snapshot" | "create_snapshot" => {
            let req: CreateSnapshotRequest = parse_params(params)?;
            to_json(&engine.create_snapshot(req).await?)?
        }
        "session.snapshot_diff" | "snapshot_diff" => {
            let args: SnapshotDiffParams = parse_params(params)?;
            to_json(
                &engine
                    .snapshot_diff(&args.snapshot_id, args.compare_to.as_ref())
                    .await?,
            )?
        }
        "session.rewind_and_fork_snapshot" | "rewind_and_fork_snapshot" => {
            let req: RewindAndForkRequest = parse_params(params)?;
            to_json(&engine.rewind_and_fork_snapshot(req).await?)?
        }
        "session.restore_snapshot" | "restore_snapshot" => {
            let req: RestoreSnapshotRequest = parse_params(params)?;
            to_json(&engine.restore_snapshot(req).await?)?
        }
        "snapshots.pin" | "session.set_snapshot_pinned" | "set_snapshot_pinned" => {
            let args: PinSnapshotParams = parse_params(params)?;
            let updated = engine
                .set_snapshot_pinned(args.snapshot_id, args.pinned)
                .await?;
            json!({ "pinned": updated })
        }
        _ => return Ok(None),
    };
    Ok(Some(value))
}
