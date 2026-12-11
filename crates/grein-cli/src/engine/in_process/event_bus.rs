use std::sync::{Arc, Mutex};

use grein_core::port::dto::EngineStreamEvent;
use tokio::sync::mpsc;

#[derive(Default)]
pub(super) struct EventBus {
    subscribers: Arc<Mutex<Vec<mpsc::UnboundedSender<EngineStreamEvent>>>>,
}

impl EventBus {
    pub(super) fn new() -> Self {
        Self::default()
    }

    pub(super) fn emit(&self, event: EngineStreamEvent) {
        if let Ok(mut subs) = self.subscribers.lock() {
            subs.retain(|tx| tx.send(event.clone()).is_ok());
        }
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
        Arc::new(move |ev| {
            if let Ok(mut subs) = subs_ref.lock() {
                subs.retain(|tx| tx.send(ev.clone()).is_ok());
            }
        })
    }

    pub(super) fn clear(&self) {
        if let Ok(mut subs) = self.subscribers.lock() {
            subs.clear();
        }
    }
}
