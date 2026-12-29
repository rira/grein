use async_trait::async_trait;
use grein_core::blackboard::BlackboardEntry;
use grein_core::model::ReviewItemId;
use grein_core::review_inbox::{
    ResolveReviewItemInput, ReviewInboxFilter, ReviewItem, UpdateReviewItemInput,
    UpsertReviewItemInput,
};
use serde_json::json;

use super::ports::ReviewInboxPort;
use super::socket_client::UnixSocketEngineClient;
use super::types::EngineError;

#[async_trait]
impl ReviewInboxPort for UnixSocketEngineClient {
    async fn upsert_review_item(
        &self,
        input: UpsertReviewItemInput,
    ) -> Result<ReviewItem, EngineError> {
        let params = serde_json::to_value(&input)
            .map_err(|e| EngineError::Protocol(format!("serialize review.upsert: {e}")))?;
        self.call_dedicated_typed("review.upsert", params).await
    }

    async fn get_review_item(&self, id: &ReviewItemId) -> Result<Option<ReviewItem>, EngineError> {
        self.call_dedicated_typed("review.get", json!({ "id": id }))
            .await
    }

    async fn update_review_item(
        &self,
        input: UpdateReviewItemInput,
    ) -> Result<ReviewItem, EngineError> {
        let params = serde_json::to_value(&input)
            .map_err(|e| EngineError::Protocol(format!("serialize review.update: {e}")))?;
        self.call_dedicated_typed("review.update", params).await
    }

    async fn resolve_review_item(
        &self,
        input: ResolveReviewItemInput,
    ) -> Result<ReviewItem, EngineError> {
        let params = serde_json::to_value(&input)
            .map_err(|e| EngineError::Protocol(format!("serialize review.resolve: {e}")))?;
        self.call_dedicated_typed("review.resolve", params).await
    }

    async fn list_review_items(
        &self,
        filter: ReviewInboxFilter,
    ) -> Result<Vec<ReviewItem>, EngineError> {
        let params = serde_json::to_value(&filter)
            .map_err(|e| EngineError::Protocol(format!("serialize review.list: {e}")))?;
        self.call_dedicated_typed("review.list", params).await
    }

    async fn list_blackboard_entries(&self) -> Result<Vec<BlackboardEntry>, EngineError> {
        self.call_dedicated_typed("workspace.blackboard", json!({}))
            .await
    }
}
