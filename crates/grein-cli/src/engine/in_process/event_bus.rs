use std::sync::{Arc, Mutex};

use grein_core::port::dto::EngineStreamEvent;
use tokio::sync::mpsc;

pub(super) const EVENT_BUS_CHANNEL_CAPACITY: usize = 1024;

type EventTap = Arc<dyn Fn(&EngineStreamEvent) + Send + Sync>;

#[derive(Default)]
pub(super) struct EventBus {
    subscribers: Arc<Mutex<Vec<mpsc::Sender<EngineStreamEvent>>>>,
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
        subscribers: &Mutex<Vec<mpsc::Sender<EngineStreamEvent>>>,
        taps: Option<&Mutex<Vec<EventTap>>>,
        event: EngineStreamEvent,
    ) {
        {
            let mut subs = subscribers.lock().unwrap_or_else(|e| e.into_inner());
            subs.retain(|tx| match tx.try_send(event.clone()) {
                Ok(()) => true,
                Err(mpsc::error::TrySendError::Full(_)) => {
                    tracing::warn!(
                        capacity = EVENT_BUS_CHANNEL_CAPACITY,
                        "evicting slow event stream subscriber (channel full)"
                    );
                    false
                }
                Err(mpsc::error::TrySendError::Closed(_)) => false,
            });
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

    pub(super) fn subscribe(&self) -> mpsc::Receiver<EngineStreamEvent> {
        let (tx, rx) = mpsc::channel(EVENT_BUS_CHANNEL_CAPACITY);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slow_consumer_is_evicted_when_bounded_channel_fills() {
        let bus = EventBus::new();
        let mut slow_rx = bus.subscribe();
        let mut fast_rx = bus.subscribe();

        for i in 0..EVENT_BUS_CHANNEL_CAPACITY {
            bus.emit(EngineStreamEvent::Error {
                message: format!("ev-{i}"),
            });
            assert!(fast_rx.try_recv().is_ok());
        }

        bus.emit(EngineStreamEvent::Error {
            message: "overflow".to_string(),
        });

        assert!(fast_rx.try_recv().is_ok(), "fast consumer stays subscribed");
        for _ in 0..EVENT_BUS_CHANNEL_CAPACITY {
            assert!(slow_rx.try_recv().is_ok());
        }
        assert!(
            matches!(slow_rx.try_recv(), Err(mpsc::error::TryRecvError::Disconnected)),
            "slow consumer must be evicted on overflow"
        );
    }
}
