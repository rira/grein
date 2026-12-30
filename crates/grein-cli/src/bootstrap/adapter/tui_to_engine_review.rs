use std::sync::atomic::Ordering;

use grein_tui::engine_port::{
    ResolveReviewItemInput, ReviewInboxFilter, ReviewItem, TuiEngineEvent,
};

use super::tui_to_engine::{is_unsupported_engine_error, EngineClientPort};
use crate::engine::GreinEngine;

impl<E: GreinEngine> EngineClientPort<E> {
    pub(super) async fn list_review_items_impl(
        &self,
        filter: ReviewInboxFilter,
    ) -> Result<Vec<ReviewItem>, String> {
        match self.client.list_review_items(filter).await {
            Ok(items) => Ok(items),
            Err(err) if is_unsupported_engine_error(&err) => Ok(Vec::new()),
            Err(err) => Err(err.to_string()),
        }
    }

    pub(super) async fn resolve_review_item_impl(
        &self,
        input: ResolveReviewItemInput,
    ) -> Result<ReviewItem, String> {
        let item = self
            .client
            .resolve_review_item(input)
            .await
            .map_err(|e| e.to_string())?;
        if !self.has_live_stream.load(Ordering::SeqCst) {
            self.emit(TuiEngineEvent::ReviewItemUpdated {
                item: Box::new(item.clone()),
            });
        }
        Ok(item)
    }
}

#[cfg(test)]
mod tests {
    use grein_core::{
        ReviewInboxFilter, ReviewItemKind, ReviewItemPriority, ReviewItemStatus,
        UpsertReviewItemInput,
    };
    use grein_tui::engine_port::{ResolveReviewItemInput, TuiEngineEvent, TuiEnginePort};

    use super::super::tui_to_engine::EngineClientPort;
    use crate::engine::{InProcessEngine, ReviewInboxPort};

    #[tokio::test]
    async fn engine_client_port_lists_and_resolves_review_items() {
        let engine = InProcessEngine::in_memory().expect("in_memory engine");
        let created = engine
            .upsert_review_item(UpsertReviewItemInput {
                kind: ReviewItemKind::Pr,
                title: "Bridge PR".to_string(),
                summary: "Verify adapter".to_string(),
                priority: ReviewItemPriority::High,
                target: Some("https://github.com/rira/grein/pull/177".to_string()),
                dedupe_key: None,
                workspace_root: None,
                thread_id: None,
                source_agent: None,
            })
            .await
            .expect("upsert");

        let port = EngineClientPort::new(engine);
        let mut rx = port.subscribe_events().await.expect("subscribe");
        let listed = port
            .list_review_items(ReviewInboxFilter::default())
            .await
            .expect("list");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, created.id);

        let resolved = port
            .resolve_review_item(ResolveReviewItemInput {
                id: created.id,
                status: ReviewItemStatus::Approved,
                resolution_note: None,
            })
            .await
            .expect("resolve");
        assert_eq!(resolved.status, ReviewItemStatus::Approved);

        let ev = tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv())
            .await
            .expect("review item updated timeout")
            .expect("review item updated event");
        assert!(matches!(
            ev,
            TuiEngineEvent::ReviewItemUpdated { item } if item.id == created.id && item.status == ReviewItemStatus::Approved
        ));
    }
}
