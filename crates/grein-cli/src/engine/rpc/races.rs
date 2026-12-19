use grein_core::model::{RaceId, ThreadId};
use grein_core::port::dto::{ResolveRaceWinnerRequest, StartRaceRequest};
use serde::Deserialize;
use serde_json::Value;

use super::super::ports::GreinEngine;
use super::super::types::EngineError;
use super::{parse_params, to_json};

#[derive(Deserialize)]
struct PreflightRaceWinnerParams {
    race_id: RaceId,
    winner_thread_id: ThreadId,
}

#[derive(Deserialize)]
struct CancelRaceParams {
    race_id: RaceId,
}

pub(super) async fn route(
    engine: &dyn GreinEngine,
    method: &str,
    params: &Value,
) -> Result<Option<Value>, EngineError> {
    let value = match method {
        "session.start_race" | "start_race" => {
            let req: StartRaceRequest = parse_params(params)?;
            to_json(&engine.start_race(req).await?)?
        }
        "session.list_races" | "list_races" => to_json(&engine.list_races().await?)?,
        "session.preflight_race_winner" | "preflight_race_winner" => {
            let args: PreflightRaceWinnerParams = parse_params(params)?;
            to_json(
                &engine
                    .preflight_race_winner(&args.race_id, &args.winner_thread_id)
                    .await?,
            )?
        }
        "session.resolve_race_winner" | "resolve_race_winner" => {
            let req: ResolveRaceWinnerRequest = parse_params(params)?;
            to_json(&engine.resolve_race_winner(req).await?)?
        }
        "session.cancel_race" | "cancel_race" => {
            let args: CancelRaceParams = parse_params(params)?;
            to_json(&engine.cancel_race(&args.race_id).await?)?
        }
        _ => return Ok(None),
    };
    Ok(Some(value))
}
