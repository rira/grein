use grein_core::{ReviewItem, ReviewItemId, ReviewItemStatus};

use crate::app::App;

use super::dispatch::RunnerLocalEvent;

pub(super) fn on_review_item_updated(app: &mut App, item: ReviewItem) {
    let should_notify = app.upsert_inbox_item(item.clone());
    if should_notify {
        app.notify_inbox_item_if_eligible(&item);
    }
}

pub(super) fn on_review_item_removed(app: &mut App, item_id: ReviewItemId) {
    app.remove_inbox_item(&item_id);
}

pub(super) fn try_handle_inbox_local_event(
    app: &mut App,
    event: RunnerLocalEvent,
) -> Option<RunnerLocalEvent> {
    match event {
        RunnerLocalEvent::InboxItemsLoaded {
            items,
            seed_silently,
        } => {
            app.apply_inbox_items_snapshot(items, seed_silently);
            None
        }
        RunnerLocalEvent::InboxItemResolved { item } => {
            let title = item.title.clone();
            let status = item.status;
            let _ = app.upsert_inbox_item(*item);
            let msg = match status {
                ReviewItemStatus::Approved => format!("✓ Acknowledged: {title}"),
                ReviewItemStatus::Dismissed => format!("Dismissed: {title}"),
                _ => format!("Updated: {title}"),
            };
            app.set_positive_toast(msg);
            None
        }
        other => Some(other),
    }
}
