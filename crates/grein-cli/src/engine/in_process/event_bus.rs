use std::sync::{Arc, Mutex};

use grein_core::port::dto::EngineStreamEvent;
use tokio::sync::mpsc;

type EventTap = Arc<dyn Fn(&EngineStreamEvent) + Send + Sync>;

#[derive(Default)]
pub(super) struct EventBus {
    subscribers: Arc<Mutex<Vec<mpsc::UnboundedSender<EngineStreamEvent>>>>,
    taps: Arc<Mutex<Vec<EventTap>>>,
}

impl EventBus {
    pub(super) fn new() -> Self {
        Self::default()
    }

    pub(super) fn set_tap(&self, tap: EventTap) {
        let mut guard = self.taps.lock().unwrap_or_else(|e| e.into_inner());
        *guard = vec![tap];
    }

    pub(super) fn add_tap(&self, tap: EventTap) {
        let mut guard = self.taps.lock().unwrap_or_else(|e| e.into_inner());
        guard.push(tap);
    }

    fn dispatch(
        subscribers: &Mutex<Vec<mpsc::UnboundedSender<EngineStreamEvent>>>,
        taps: Option<&Mutex<Vec<EventTap>>>,
        event: EngineStreamEvent,
    ) {
        {
            let mut subs = subscribers.lock().unwrap_or_else(|e| e.into_inner());
            subs.retain(|tx| tx.send(event.clone()).is_ok());
        }
        if let Some(taps_lock) = taps {
            let tap_fns: Vec<EventTap> = {
                let guard = taps_lock.lock().unwrap_or_else(|e| e.into_inner());
                guard.clone()
            };
            for cb in tap_fns {
                cb(&event);
            }
        }
    }

    pub(super) fn emit(&self, event: EngineStreamEvent) {
        Self::dispatch(&self.subscribers, Some(&self.taps), event);
    }

    pub(super) fn subscribe(&self) -> mpsc::UnboundedReceiver<EngineStreamEvent> {
        let (tx, rx) = mpsc::unbounded_channel();
        let mut subs = self.subscribers.lock().unwrap_or_else(|e| e.into_inner());
        subs.push(tx);
        rx
    }

    pub(super) fn emitter_callback(&self) -> Arc<dyn Fn(EngineStreamEvent) + Send + Sync> {
        let subs_ref = Arc::clone(&self.subscribers);
        let taps_ref = Arc::clone(&self.taps);
        Arc::new(move |ev| {
            Self::dispatch(&subs_ref, Some(&taps_ref), ev);
        })
    }

    pub(super) fn raw_emitter_callback(&self) -> Arc<dyn Fn(EngineStreamEvent) + Send + Sync> {
        let subs_ref = Arc::clone(&self.subscribers);
        Arc::new(move |ev| {
            Self::dispatch(&subs_ref, None, ev);
        })
    }

    pub(super) fn clear(&self) {
        let mut subs = self.subscribers.lock().unwrap_or_else(|e| e.into_inner());
        subs.clear();
    }
}
