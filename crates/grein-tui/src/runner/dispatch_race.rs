use std::sync::Arc;

use tokio::sync::mpsc;

use crate::app::AppAction;
use crate::engine_port::TuiEnginePort;

use super::dispatch::{poll_metadata_to_local, RunnerLocalEvent};

fn parse_thread_id(raw: &str) -> Result<grein_core::model::ThreadId, String> {
    serde_json::from_value(serde_json::Value::String(raw.trim().to_string()))
        .map_err(|err| format!("Invalid thread id '{raw}': {err}"))
}

pub(super) fn try_dispatch_race_action(
    engine: &Arc<dyn TuiEnginePort>,
    action: AppAction,
    local_ev_tx: &mpsc::UnboundedSender<RunnerLocalEvent>,
) -> Result<(), AppAction> {
    match action {
        AppAction::StartRace {
            parent_thread_id,
            prompt,
            racers,
        } => {
            let parent_id = match parse_thread_id(&parent_thread_id) {
                Ok(id) => id,
                Err(err) => {
                    let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                        "Start race failed: {err}"
                    )));
                    return Ok(());
                }
            };
            let engine = Arc::clone(engine);
            let local_ev_tx = local_ev_tx.clone();
            tokio::spawn(async move {
                let req = grein_core::StartRaceRequest {
                    parent_thread_id: parent_id,
                    prompt,
                    racers,
                };
                match engine.start_race(req).await {
                    Ok(race) => {
                        let _ =
                            local_ev_tx.send(RunnerLocalEvent::RaceStarted(Box::new(race)));
                        poll_metadata_to_local(engine.as_ref(), &local_ev_tx).await;
                    }
                    Err(err) => {
                        let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                            "Start race failed: {err}"
                        )));
                    }
                }
            });
            Ok(())
        }
        AppAction::PreflightRaceWinner {
            race_id,
            winner_thread_id,
        } => {
            let engine = Arc::clone(engine);
            let local_ev_tx = local_ev_tx.clone();
            tokio::spawn(async move {
                match engine
                    .preflight_race_winner(&race_id, &winner_thread_id)
                    .await
                {
                    Ok(race) => {
                        let _ =
                            local_ev_tx.send(RunnerLocalEvent::RaceUpdated(Box::new(race)));
                    }
                    Err(err) => {
                        let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                            "Race preflight failed: {err}"
                        )));
                    }
                }
            });
            Ok(())
        }
        AppAction::ResolveRaceWinner {
            race_id,
            winner_thread_id,
            mode,
            allow_dirty_target,
            prune_losers,
        } => {
            let winner_id = match parse_thread_id(&winner_thread_id) {
                Ok(id) => id,
                Err(err) => {
                    let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                        "Resolve race failed: {err}"
                    )));
                    return Ok(());
                }
            };
            let engine = Arc::clone(engine);
            let local_ev_tx = local_ev_tx.clone();
            tokio::spawn(async move {
                let req = grein_core::ResolveRaceWinnerRequest {
                    race_id,
                    winner_thread_id: winner_id,
                    mode,
                    allow_dirty_target,
                    prune_losers,
                };
                match engine.resolve_race_winner(req).await {
                    Ok(result) => {
                        let _ =
                            local_ev_tx.send(RunnerLocalEvent::RaceResolved(Box::new(result)));
                        poll_metadata_to_local(engine.as_ref(), &local_ev_tx).await;
                    }
                    Err(err) => {
                        let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                            "Resolve race failed: {err}"
                        )));
                    }
                }
            });
            Ok(())
        }
        AppAction::CancelRace { race_id } => {
            let engine = Arc::clone(engine);
            let local_ev_tx = local_ev_tx.clone();
            tokio::spawn(async move {
                match engine.cancel_race(&race_id).await {
                    Ok(race) => {
                        let _ =
                            local_ev_tx.send(RunnerLocalEvent::RaceUpdated(Box::new(race)));
                    }
                    Err(err) => {
                        let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                            "Cancel race failed: {err}"
                        )));
                    }
                }
            });
            Ok(())
        }
        other => Err(other),
    }
}
