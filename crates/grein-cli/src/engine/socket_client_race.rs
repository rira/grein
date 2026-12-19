use async_trait::async_trait;
use grein_core::model::{RaceId, ThreadId};
use grein_core::port::dto::{
    RaceSnapshot, ResolveRaceWinnerRequest, ResolveRaceWinnerResult, StartRaceRequest,
};
use serde_json::json;

use super::ports::RaceUseCasePort;
use super::socket_client::UnixSocketEngineClient;
use super::types::EngineError;

#[async_trait]
impl RaceUseCasePort for UnixSocketEngineClient {
    async fn start_race(&self, req: StartRaceRequest) -> Result<RaceSnapshot, EngineError> {
        let params = serde_json::to_value(&req)
            .map_err(|e| EngineError::Protocol(format!("serialize start_race: {e}")))?;
        self.call_dedicated_typed("session.start_race", params)
            .await
    }

    async fn list_races(&self) -> Result<Vec<RaceSnapshot>, EngineError> {
        self.call_dedicated_typed("session.list_races", json!({}))
            .await
    }

    async fn preflight_race_winner(
        &self,
        race_id: &RaceId,
        winner_thread_id: &ThreadId,
    ) -> Result<RaceSnapshot, EngineError> {
        self.call_dedicated_typed(
            "session.preflight_race_winner",
            json!({
                "race_id": race_id,
                "winner_thread_id": winner_thread_id,
            }),
        )
        .await
    }

    async fn resolve_race_winner(
        &self,
        req: ResolveRaceWinnerRequest,
    ) -> Result<ResolveRaceWinnerResult, EngineError> {
        let params = serde_json::to_value(&req)
            .map_err(|e| EngineError::Protocol(format!("serialize resolve_race_winner: {e}")))?;
        self.call_dedicated_typed("session.resolve_race_winner", params)
            .await
    }

    async fn cancel_race(&self, race_id: &RaceId) -> Result<RaceSnapshot, EngineError> {
        self.call_dedicated_typed("session.cancel_race", json!({ "race_id": race_id }))
            .await
    }
}
