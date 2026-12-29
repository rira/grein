use std::sync::Arc;

use grein_core::blackboard::BlackboardEntry;
use grein_core::error::CoreError;
use grein_core::model::ReviewItemId;
use grein_core::port::dto::EngineStreamEvent;
use grein_core::review_inbox::{
    ResolveReviewItemInput, ReviewInboxFilter, ReviewItem, UpdateReviewItemInput,
    UpsertReviewItemInput,
};

use super::super::types::EngineError;
use super::EngineRuntime;

fn map_review_core_err(err: CoreError) -> EngineError {
    match err {
        CoreError::Validation(msg) => EngineError::InvalidParams(msg),
        CoreError::ReviewItemNotFound(id) => EngineError::NotFound(format!("review item {id}")),
        CoreError::ThreadNotFound(id) => EngineError::NotFound(format!("thread {id}")),
        other => EngineError::Storage(other.to_string()),
    }
}

#[derive(Clone)]
pub(super) struct ReviewInboxService {
    runtime: Arc<EngineRuntime>,
}

impl ReviewInboxService {
    pub(super) fn new(runtime: Arc<EngineRuntime>) -> Self {
        Self { runtime }
    }

    pub(super) async fn upsert_review_item(
        &self,
        input: UpsertReviewItemInput,
    ) -> Result<ReviewItem, EngineError> {
        let storage = Arc::clone(&self.runtime.storage);
        let item = tokio::task::spawn_blocking(move || storage.upsert_review_item(&input))
            .await
            .map_err(|e| EngineError::Storage(format!("review upsert task failed: {e}")))?
            .map_err(map_review_core_err)?;
        self.runtime.emit_tui(EngineStreamEvent::ReviewItemUpdated {
            item: Box::new(item.clone()),
        });
        Ok(item)
    }

    pub(super) async fn get_review_item(
        &self,
        id: &ReviewItemId,
    ) -> Result<Option<ReviewItem>, EngineError> {
        let storage = Arc::clone(&self.runtime.storage);
        let target_id = *id;
        tokio::task::spawn_blocking(move || storage.get_review_item(&target_id))
            .await
            .map_err(|e| EngineError::Storage(format!("review get task failed: {e}")))?
            .map_err(map_review_core_err)
    }

    pub(super) async fn update_review_item(
        &self,
        input: UpdateReviewItemInput,
    ) -> Result<ReviewItem, EngineError> {
        let storage = Arc::clone(&self.runtime.storage);
        let item = tokio::task::spawn_blocking(move || storage.update_review_item(&input))
            .await
            .map_err(|e| EngineError::Storage(format!("review update task failed: {e}")))?
            .map_err(map_review_core_err)?;
        self.runtime.emit_tui(EngineStreamEvent::ReviewItemUpdated {
            item: Box::new(item.clone()),
        });
        Ok(item)
    }

    pub(super) async fn resolve_review_item(
        &self,
        input: ResolveReviewItemInput,
    ) -> Result<ReviewItem, EngineError> {
        let storage = Arc::clone(&self.runtime.storage);
        let item = tokio::task::spawn_blocking(move || storage.resolve_review_item(&input))
            .await
            .map_err(|e| EngineError::Storage(format!("review resolve task failed: {e}")))?
            .map_err(map_review_core_err)?;
        self.runtime.emit_tui(EngineStreamEvent::ReviewItemUpdated {
            item: Box::new(item.clone()),
        });
        Ok(item)
    }

    pub(super) async fn list_review_items(
        &self,
        filter: ReviewInboxFilter,
    ) -> Result<Vec<ReviewItem>, EngineError> {
        let storage = Arc::clone(&self.runtime.storage);
        tokio::task::spawn_blocking(move || storage.list_review_items(&filter))
            .await
            .map_err(|e| EngineError::Storage(format!("review list task failed: {e}")))?
            .map_err(map_review_core_err)
    }

    pub(super) async fn list_blackboard_entries(
        &self,
    ) -> Result<Vec<BlackboardEntry>, EngineError> {
        let storage = Arc::clone(&self.runtime.storage);
        tokio::task::spawn_blocking(move || storage.list_blackboard_entries())
            .await
            .map_err(|e| EngineError::Storage(format!("blackboard list task failed: {e}")))?
            .map_err(map_review_core_err)
    }
}
