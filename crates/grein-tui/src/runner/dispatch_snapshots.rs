use std::sync::Arc;

use grein_core::{CreateSnapshotRequest, RestoreSnapshotRequest, RewindAndForkRequest};
use tokio::sync::mpsc;

use crate::app::AppAction;
use crate::engine_port::TuiEnginePort;

use super::dispatch::{poll_metadata_to_local, RunnerLocalEvent};

fn parse_thread_id(raw: &str) -> Result<grein_core::model::ThreadId, String> {
    serde_json::from_value(serde_json::Value::String(raw.trim().to_string()))
        .map_err(|err| format!("Invalid thread id '{raw}': {err}"))
}

pub(super) fn try_dispatch_snapshot_action(
    engine: &Arc<dyn TuiEnginePort>,
    action: AppAction,
    local_ev_tx: &mpsc::UnboundedSender<RunnerLocalEvent>,
) -> Result<(), AppAction> {
    match action {
        AppAction::ListSnapshots { thread_id } => {
            let engine = Arc::clone(engine);
            let local_ev_tx = local_ev_tx.clone();
            tokio::spawn(async move {
                match engine.list_snapshots(Some(&thread_id)).await {
                    Ok(snapshots) => {
                        let _ = local_ev_tx.send(RunnerLocalEvent::SnapshotsLoaded {
                            thread_id,
                            snapshots,
                        });
                    }
                    Err(err) => {
                        let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                            "Failed to load snapshots: {err}"
                        )));
                    }
                }
            });
            Ok(())
        }
        AppAction::CreateSnapshot {
            thread_id,
            label,
            pinned,
        } => {
            let parsed_tid = match parse_thread_id(&thread_id) {
                Ok(id) => id,
                Err(err) => {
                    let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                        "Create checkpoint failed: {err}"
                    )));
                    return Ok(());
                }
            };
            let engine = Arc::clone(engine);
            let local_ev_tx = local_ev_tx.clone();
            tokio::spawn(async move {
                let req = CreateSnapshotRequest {
                    thread_id: parsed_tid,
                    label,
                    pinned,
                };
                match engine.create_snapshot(req).await {
                    Ok(snapshot) => {
                        let _ =
                            local_ev_tx.send(RunnerLocalEvent::SnapshotCreated(Box::new(snapshot)));
                    }
                    Err(err) => {
                        let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                            "Create checkpoint failed: {err}"
                        )));
                    }
                }
            });
            Ok(())
        }
        AppAction::PreviewSnapshotDiff {
            snapshot_id,
            compare_to,
            request_id,
        } => {
            let engine = Arc::clone(engine);
            let local_ev_tx = local_ev_tx.clone();
            tokio::spawn(async move {
                match engine
                    .snapshot_diff(&snapshot_id, compare_to.as_ref())
                    .await
                {
                    Ok(diff) => {
                        let _ = local_ev_tx.send(RunnerLocalEvent::SnapshotDiffLoaded {
                            diff: Box::new(diff),
                            request_id,
                        });
                    }
                    Err(err) => {
                        let _ = local_ev_tx.send(RunnerLocalEvent::SnapshotDiffFailed {
                            snapshot_id,
                            compare_to,
                            request_id,
                            err: err.to_string(),
                        });
                    }
                }
            });
            Ok(())
        }
        AppAction::RewindAndForkSnapshot { snapshot_id, title } => {
            let engine = Arc::clone(engine);
            let local_ev_tx = local_ev_tx.clone();
            tokio::spawn(async move {
                let req = RewindAndForkRequest { snapshot_id, title };
                match engine.rewind_and_fork_snapshot(req).await {
                    Ok(result) => {
                        let new_tid = result.thread_id.to_string();
                        let optimistic = crate::engine_port::ThreadMeta {
                            thread_id: new_tid.clone(),
                            parent_thread_id: Some(result.snapshot.thread_id.to_string()),
                            kind: grein_core::ThreadKind::Agent,
                            cwd: (!result.worktree_path.is_empty())
                                .then(|| result.worktree_path.clone()),
                            git_branch: result.branch_name.clone(),
                            workspace_root: (!result.snapshot.workspace_root.is_empty())
                                .then(|| result.snapshot.workspace_root.clone()),
                            ..crate::engine_port::ThreadMeta::default()
                        };
                        let _ =
                            local_ev_tx.send(RunnerLocalEvent::OptimisticThreadMeta(optimistic));
                        let thread = crate::engine_port::HydratedThread {
                            id: new_tid,
                            title: result.title.clone(),
                            ..crate::engine_port::HydratedThread::default()
                        };
                        let _ = local_ev_tx.send(RunnerLocalEvent::Engine(
                            crate::engine_port::TuiEngineEvent::ThreadCreated { thread },
                        ));
                        let _ = local_ev_tx
                            .send(RunnerLocalEvent::SnapshotRewoundAndForked(Box::new(result)));
                        poll_metadata_to_local(engine.as_ref(), &local_ev_tx).await;
                    }
                    Err(err) => {
                        let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                            "Rewind & fork failed: {err}"
                        )));
                    }
                }
            });
            Ok(())
        }
        AppAction::RestoreSnapshot {
            snapshot_id,
            restore_conversation,
        } => {
            let engine = Arc::clone(engine);
            let local_ev_tx = local_ev_tx.clone();
            tokio::spawn(async move {
                let req = RestoreSnapshotRequest {
                    snapshot_id,
                    restore_conversation,
                };
                match engine.restore_snapshot(req).await {
                    Ok(result) => {
                        let _ =
                            local_ev_tx.send(RunnerLocalEvent::SnapshotRestored(Box::new(result)));
                    }
                    Err(err) => {
                        let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                            "Restore snapshot failed: {err}"
                        )));
                    }
                }
            });
            Ok(())
        }
        AppAction::SetSnapshotPinned {
            thread_id,
            snapshot_id,
            pinned,
        } => {
            let engine = Arc::clone(engine);
            let local_ev_tx = local_ev_tx.clone();
            tokio::spawn(async move {
                match engine.set_snapshot_pinned(&snapshot_id, pinned).await {
                    Ok(true) => {
                        let _ = local_ev_tx.send(RunnerLocalEvent::SnapshotPinUpdated {
                            thread_id,
                            snapshot_id,
                            pinned,
                        });
                    }
                    Ok(false) => {
                        let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(
                            "Checkpoint not found".to_string(),
                        ));
                    }
                    Err(err) => {
                        let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                            "Update checkpoint pin failed: {err}"
                        )));
                    }
                }
            });
            Ok(())
        }
        other => Err(other),
    }
}
