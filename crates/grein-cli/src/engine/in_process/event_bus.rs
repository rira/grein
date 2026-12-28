use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use grein_core::port::dto::EngineStreamEvent;
use tokio::sync::mpsc;

pub(super) const EVENT_BUS_CHANNEL_CAPACITY: usize = 4096;

type EventTap = Arc<dyn Fn(&EngineStreamEvent) + Send + Sync>;

/// Bounded in-process fan-out bus for [`EngineStreamEvent`] notifications.
///
/// Each subscriber gets a channel bounded to [`EVENT_BUS_CHANNEL_CAPACITY`] events.
/// Slow consumers whose channel fills are intentionally evicted (their sender is dropped)
/// rather than blocking producers or growing memory unboundedly; affected clients observe
/// disconnect and must reconnect and re-hydrate authoritative state from the engine.
#[derive(Default)]
pub(super) struct EventBus {
    subscribers: Arc<Mutex<Vec<mpsc::Sender<EngineStreamEvent>>>>,
    taps: Arc<Mutex<Vec<EventTap>>>,
    closed: AtomicBool,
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
        let has_taps = taps.is_some();
        let (evicted, dropped_senders, tap_event) = {
            let mut subs = subscribers.lock().unwrap_or_else(|e| e.into_inner());
            let mut evicted = 0usize;
            let mut dropped_senders = Vec::new();
            let mut idx = 0usize;
            let mut remaining = subs.len();
            let mut event_opt = Some(event);
            while idx < subs.len() {
                let is_last = remaining == 1;
                remaining -= 1;
                let payload = if is_last && !has_taps {
                    match event_opt.take() {
                        Some(ev) => ev,
                        None => {
                            dropped_senders.push(subs.swap_remove(idx));
                            continue;
                        }
                    }
                } else {
                    match event_opt.as_ref() {
                        Some(ev) => ev.clone(),
                        None => {
                            dropped_senders.push(subs.swap_remove(idx));
                            continue;
                        }
                    }
                };
                match subs[idx].try_send(payload) {
                    Ok(()) => idx += 1,
                    Err(mpsc::error::TrySendError::Full(_)) => {
                        evicted += 1;
                        dropped_senders.push(subs.swap_remove(idx));
                    }
                    Err(mpsc::error::TrySendError::Closed(_)) => {
                        dropped_senders.push(subs.swap_remove(idx));
                    }
                }
            }
            (evicted, dropped_senders, event_opt)
        };
        drop(dropped_senders);
        if evicted > 0 {
            tracing::warn!(
                evicted,
                capacity = EVENT_BUS_CHANNEL_CAPACITY,
                "evicting slow event stream subscriber(s) (channel full)"
            );
        }
        if let (Some(taps_lock), Some(ev)) = (taps, tap_event) {
            let tap_fns: Vec<EventTap> = {
                let guard = taps_lock.lock().unwrap_or_else(|e| e.into_inner());
                guard.clone()
            };
            for cb in tap_fns {
                cb(&ev);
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

    pub(super) fn try_subscribe(&self) -> Option<mpsc::Receiver<EngineStreamEvent>> {
        let (tx, rx) = mpsc::channel(EVENT_BUS_CHANNEL_CAPACITY);
        let mut subs = self.subscribers.lock().unwrap_or_else(|e| e.into_inner());
        if self.closed.load(Ordering::Acquire) {
            return None;
        }
        subs.push(tx);
        Some(rx)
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
        let cleared = {
            let mut subs = self.subscribers.lock().unwrap_or_else(|e| e.into_inner());
            self.closed.store(true, Ordering::Release);
            std::mem::take(&mut *subs)
        };
        drop(cleared);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_bus_capacity_is_4096_and_handles_burst_above_1024() {
        assert_eq!(EVENT_BUS_CHANNEL_CAPACITY, 4096);
        let bus = EventBus::new();
        let mut rx = bus.subscribe();

        for i in 0..2048 {
            bus.emit(EngineStreamEvent::Error {
                message: format!("burst-{i}"),
            });
        }
        for i in 0..2048 {
            let ev = rx.try_recv().expect("burst event must not be evicted");
            assert!(
                matches!(ev, EngineStreamEvent::Error { message } if message == format!("burst-{i}"))
            );
        }
    }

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
            matches!(
                slow_rx.try_recv(),
                Err(mpsc::error::TryRecvError::Disconnected)
            ),
            "slow consumer must be evicted on overflow"
        );
    }

    #[test]
    fn try_subscribe_returns_none_after_clear() {
        let bus = EventBus::new();
        assert!(bus.try_subscribe().is_some());
        bus.clear();
        assert!(bus.try_subscribe().is_none());
    }
}
