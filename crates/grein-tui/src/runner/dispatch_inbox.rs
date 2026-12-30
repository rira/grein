use std::sync::Arc;

use grein_core::{ResolveReviewItemInput, ReviewInboxFilter, ReviewItemId, ReviewItemStatus};
use tokio::sync::mpsc;

use crate::app::AppAction;
use crate::engine_port::TuiEnginePort;

use super::dispatch::RunnerLocalEvent;

fn parse_review_item_id(raw: &str) -> Result<ReviewItemId, String> {
    serde_json::from_value(serde_json::Value::String(raw.trim().to_string()))
        .map_err(|err| format!("Invalid review item id '{raw}': {err}"))
}

fn spawn_resolve_review_item(
    engine: Arc<dyn TuiEnginePort>,
    id: String,
    status: ReviewItemStatus,
    action_label: &'static str,
    local_ev_tx: mpsc::UnboundedSender<RunnerLocalEvent>,
) {
    let parsed_id = match parse_review_item_id(&id) {
        Ok(parsed) => parsed,
        Err(err) => {
            let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                "{action_label} failed: {err}"
            )));
            return;
        }
    };
    tokio::spawn(async move {
        let input = ResolveReviewItemInput {
            id: parsed_id,
            status,
            resolution_note: None,
        };
        match engine.resolve_review_item(input).await {
            Ok(item) => {
                let _ = local_ev_tx.send(RunnerLocalEvent::InboxItemResolved {
                    item: Box::new(item),
                });
            }
            Err(err) => {
                let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                    "{action_label} failed: {err}"
                )));
            }
        }
    });
}

pub(super) fn try_dispatch_inbox_action(
    engine: &Arc<dyn TuiEnginePort>,
    action: AppAction,
    local_ev_tx: &mpsc::UnboundedSender<RunnerLocalEvent>,
) -> Result<(), AppAction> {
    match action {
        AppAction::FetchInboxItems => {
            let engine = Arc::clone(engine);
            let local_ev_tx = local_ev_tx.clone();
            tokio::spawn(async move {
                match engine.list_review_items(ReviewInboxFilter::default()).await {
                    Ok(items) => {
                        let _ = local_ev_tx.send(RunnerLocalEvent::InboxItemsLoaded {
                            items,
                            seed_silently: true,
                        });
                    }
                    Err(err) => {
                        let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                            "Failed to load review inbox: {err}"
                        )));
                    }
                }
            });
            Ok(())
        }
        AppAction::AckInboxItem { id } => {
            spawn_resolve_review_item(
                Arc::clone(engine),
                id,
                ReviewItemStatus::Approved,
                "Acknowledge review item",
                local_ev_tx.clone(),
            );
            Ok(())
        }
        AppAction::DismissInboxItem { id } => {
            spawn_resolve_review_item(
                Arc::clone(engine),
                id,
                ReviewItemStatus::Dismissed,
                "Dismiss review item",
                local_ev_tx.clone(),
            );
            Ok(())
        }
        other => Err(other),
    }
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::sync::Mutex;

    use grein_core::{ReviewItem, ReviewItemKind, ReviewItemPriority};

    use super::*;
    use crate::app::App;
    use crate::engine_port::{HydratedSession, TuiEngineEvent};
    use crate::runner::engine_events_inbox::try_handle_inbox_local_event;

    struct StubInboxEngine {
        items: Vec<ReviewItem>,
        resolved: Mutex<Vec<ResolveReviewItemInput>>,
    }

    #[async_trait::async_trait]
    impl TuiEnginePort for StubInboxEngine {
        async fn hydrate_session(&self) -> io::Result<HydratedSession> {
            Ok(HydratedSession {
                active_thread_id: String::new(),
                threads: Vec::new(),
            })
        }
        async fn send_turn(&self, _thread_id: &str, _prompt: &str) -> io::Result<()> {
            Ok(())
        }
        async fn fork_thread(&self, _thread_id: &str, _anchor_id: &str) -> io::Result<String> {
            Ok(String::new())
        }
        async fn merge_thread(&self, _source_id: &str, _target_id: &str) -> io::Result<()> {
            Ok(())
        }
        async fn resolve_permission(&self, _request_id: &str, _approved: bool) -> io::Result<()> {
            Ok(())
        }
        async fn subscribe_events(&self) -> io::Result<mpsc::UnboundedReceiver<TuiEngineEvent>> {
            let (_tx, rx) = mpsc::unbounded_channel();
            Ok(rx)
        }
        async fn list_review_items(
            &self,
            _filter: ReviewInboxFilter,
        ) -> Result<Vec<ReviewItem>, String> {
            Ok(self.items.clone())
        }
        async fn resolve_review_item(
            &self,
            input: ResolveReviewItemInput,
        ) -> Result<ReviewItem, String> {
            self.resolved.lock().unwrap().push(input.clone());
            let mut item = self
                .items
                .iter()
                .find(|i| i.id == input.id)
                .cloned()
                .ok_or_else(|| "not found".to_string())?;
            item.status = input.status;
            Ok(item)
        }
    }

    fn sample_item(title: &str) -> ReviewItem {
        ReviewItem {
            id: ReviewItemId::new(),
            kind: ReviewItemKind::Pr,
            status: ReviewItemStatus::Pending,
            priority: ReviewItemPriority::High,
            title: title.to_string(),
            summary: String::new(),
            target: Some("https://github.com/rira/grein/pull/177".to_string()),
            dedupe_key: None,
            workspace_root: None,
            thread_id: None,
            source_agent: None,
            resolution_note: None,
            created_at_ms: 100,
            updated_at_ms: 200,
            resolved_at_ms: None,
        }
    }

    #[tokio::test]
    async fn fetch_and_ack_inbox_actions_roundtrip_into_app_state() {
        let item = sample_item("Ship PR-2");
        let id = item.id;
        let engine = Arc::new(StubInboxEngine {
            items: vec![item],
            resolved: Mutex::new(Vec::new()),
        });
        let port: Arc<dyn TuiEnginePort> = engine.clone();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut app = App::new();

        assert!(try_dispatch_inbox_action(&port, AppAction::FetchInboxItems, &tx).is_ok());
        let loaded = rx.recv().await.expect("loaded event");
        assert!(try_handle_inbox_local_event(&mut app, loaded).is_none());
        assert_eq!(app.interaction.inbox_items.len(), 1);
        assert!(app.dopamine.notified_inbox_ids.contains(&id.to_string()));

        assert!(try_dispatch_inbox_action(
            &port,
            AppAction::AckInboxItem { id: id.to_string() },
            &tx
        )
        .is_ok());
        let resolved = rx.recv().await.expect("resolved event");
        assert!(try_handle_inbox_local_event(&mut app, resolved).is_none());
        assert!(app.interaction.inbox_items.is_empty());
        assert_eq!(
            engine.resolved.lock().unwrap()[0].status,
            ReviewItemStatus::Approved
        );
    }

    #[tokio::test]
    async fn dismiss_inbox_action_resolves_as_dismissed() {
        let item = sample_item("Stale blocker");
        let id = item.id;
        let engine = Arc::new(StubInboxEngine {
            items: vec![item.clone()],
            resolved: Mutex::new(Vec::new()),
        });
        let port: Arc<dyn TuiEnginePort> = engine.clone();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut app = App::new();
        app.apply_inbox_items_snapshot(vec![item], true);

        assert!(try_dispatch_inbox_action(
            &port,
            AppAction::DismissInboxItem { id: id.to_string() },
            &tx
        )
        .is_ok());
        let resolved = rx.recv().await.expect("resolved event");
        assert!(try_handle_inbox_local_event(&mut app, resolved).is_none());
        assert!(app.interaction.inbox_items.is_empty());
        assert_eq!(
            engine.resolved.lock().unwrap()[0].status,
            ReviewItemStatus::Dismissed
        );
    }
}
