use std::sync::{Arc, Mutex};

use grein_core::port::dto::EngineStreamEvent;
use tokio::sync::mpsc;

type EventTap = Arc<dyn Fn(&EngineStreamEvent) + Send + Sync>;

#[derive(Default)]
pub(super) struct EventBus {
    subscribers: Arc<Mutex<Vec<mpsc::UnboundedSender<EngineStreamEvent>>>>,
    tap: Arc<Mutex<Option<EventTap>>>,
}

impl EventBus {
    pub(super) fn new() -> Self {
        Self::default()
    }

    pub(super) fn set_tap(&self, tap: EventTap) {
        if let Ok(mut guard) = self.tap.lock() {
            *guard = Some(tap);
        }
    }

    fn dispatch(
        subscribers: &Mutex<Vec<mpsc::UnboundedSender<EngineStreamEvent>>>,
        tap: Option<&Mutex<Option<EventTap>>>,
        event: EngineStreamEvent,
    ) {
        if let Ok(mut subs) = subscribers.lock() {
            subs.retain(|tx| tx.send(event.clone()).is_ok());
        }
        if let Some(tap_lock) = tap {
            let tap_fn = tap_lock.lock().ok().and_then(|g| g.clone());
            if let Some(cb) = tap_fn {
                cb(&event);
            }
        }
    }

    pub(super) fn emit(&self, event: EngineStreamEvent) {
        Self::dispatch(&self.subscribers, Some(&self.tap), event);
    }

    pub(super) fn subscribe(&self) -> mpsc::UnboundedReceiver<EngineStreamEvent> {
        let (tx, rx) = mpsc::unbounded_channel();
        if let Ok(mut subs) = self.subscribers.lock() {
            subs.push(tx);
        }
        rx
    }

    pub(super) fn emitter_callback(&self) -> Arc<dyn Fn(EngineStreamEvent) + Send + Sync> {
        let subs_ref = Arc::clone(&self.subscribers);
        let tap_ref = Arc::clone(&self.tap);
        Arc::new(move |ev| {
            Self::dispatch(&subs_ref, Some(&tap_ref), ev);
        })
    }

    pub(super) fn raw_emitter_callback(&self) -> Arc<dyn Fn(EngineStreamEvent) + Send + Sync> {
        let subs_ref = Arc::clone(&self.subscribers);
        Arc::new(move |ev| {
            Self::dispatch(&subs_ref, None, ev);
        })
    }

    pub(super) fn clear(&self) {
        if let Ok(mut subs) = self.subscribers.lock() {
            subs.clear();
        }
    }
}
