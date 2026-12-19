use std::sync::atomic::Ordering;

use grein_core::model::ThreadId;
use grein_tui::engine_port::{
    RaceId, RaceSnapshot, ResolveRaceWinnerRequest, ResolveRaceWinnerResult, StartRaceRequest,
    TuiEngineEvent,
};

use super::tui_to_engine::{is_unsupported_engine_error, EngineClientPort};
use crate::engine::{parse_typed_id, GreinEngine};

impl<E: GreinEngine> EngineClientPort<E> {
    pub(super) async fn start_race_impl(
        &self,
        req: StartRaceRequest,
    ) -> Result<RaceSnapshot, String> {
        let race = self
            .client
            .start_race(req)
            .await
            .map_err(|e| e.to_string())?;
        if !self.has_live_stream.load(Ordering::SeqCst) {
            let _ = self.fetch_and_emit_thread_metadata().await;
            self.emit(TuiEngineEvent::RaceUpdated {
                race: Box::new(race.clone()),
            });
        }
        Ok(race)
    }

    pub(super) async fn list_races_impl(&self) -> Result<Vec<RaceSnapshot>, String> {
        match self.client.list_races().await {
            Ok(races) => Ok(races),
            Err(err) if is_unsupported_engine_error(&err) => Ok(Vec::new()),
            Err(err) => Err(err.to_string()),
        }
    }

    pub(super) async fn preflight_race_winner_impl(
        &self,
        race_id: &RaceId,
        winner_thread_id: &str,
    ) -> Result<RaceSnapshot, String> {
        let tid: ThreadId = parse_typed_id(winner_thread_id)
            .ok_or_else(|| format!("invalid winner_thread_id: {winner_thread_id}"))?;
        let race = self
            .client
            .preflight_race_winner(race_id, &tid)
            .await
            .map_err(|e| e.to_string())?;
        if !self.has_live_stream.load(Ordering::SeqCst) {
            self.emit(TuiEngineEvent::RaceUpdated {
                race: Box::new(race.clone()),
            });
        }
        Ok(race)
    }

    pub(super) async fn resolve_race_winner_impl(
        &self,
        req: ResolveRaceWinnerRequest,
    ) -> Result<ResolveRaceWinnerResult, String> {
        let result = self
            .client
            .resolve_race_winner(req)
            .await
            .map_err(|e| e.to_string())?;
        if !self.has_live_stream.load(Ordering::SeqCst) {
            let _ = self.fetch_and_emit_thread_metadata().await;
            self.emit(TuiEngineEvent::RaceUpdated {
                race: Box::new(result.race.clone()),
            });
        }
        Ok(result)
    }

    pub(super) async fn cancel_race_impl(&self, race_id: &RaceId) -> Result<RaceSnapshot, String> {
        let race = self
            .client
            .cancel_race(race_id)
            .await
            .map_err(|e| e.to_string())?;
        if !self.has_live_stream.load(Ordering::SeqCst) {
            self.emit(TuiEngineEvent::RaceUpdated {
                race: Box::new(race.clone()),
            });
        }
        Ok(race)
    }
}
