use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};

use tokio::sync::mpsc;

use super::lock;
use super::protocol::{DriverEvent, JsonRpcMessage};

const MAX_EARLY_EVENTS_PER_SESSION: usize = 64;

type SinkMap = HashMap<String, mpsc::UnboundedSender<DriverEvent>>;
pub(super) type SessionSinkMap = Arc<Mutex<SinkMap>>;

#[derive(Default)]
pub(super) struct PersistentSinkState {
    pub(super) sinks: SinkMap,
    pub(super) early_events: HashMap<String, VecDeque<DriverEvent>>,
}

pub(super) type PersistentSinkStateMap = Arc<Mutex<PersistentSinkState>>;

fn remove_sink_from_map_if_same(
    sinks: &mut SinkMap,
    session_id: &str,
    expected: &mpsc::UnboundedSender<DriverEvent>,
) {
    if sinks
        .get(session_id)
        .is_some_and(|existing| existing.same_channel(expected))
    {
        sinks.remove(session_id);
    }
}

fn buffer_early_event(state: &mut PersistentSinkState, session_id: &str, event: DriverEvent) {
    let queue = state
        .early_events
        .entry(session_id.to_string())
        .or_default();
    if queue.len() >= MAX_EARLY_EVENTS_PER_SESSION {
        queue.pop_front();
    }
    queue.push_back(event);
}

#[derive(Clone, Default)]
pub(super) struct SessionRouter {
    session_sinks: SessionSinkMap,
    persistent_state: PersistentSinkStateMap,
    active_prompts: Arc<Mutex<HashMap<String, usize>>>,
}

pub(super) struct ActivePromptGuard {
    session_id: String,
    active_prompts: Arc<Mutex<HashMap<String, usize>>>,
}

impl Drop for ActivePromptGuard {
    fn drop(&mut self) {
        let mut guard = lock(&self.active_prompts);
        if let Some(count) = guard.get_mut(&self.session_id) {
            if *count <= 1 {
                guard.remove(&self.session_id);
            } else {
                *count -= 1;
            }
        }
    }
}

impl SessionRouter {
    pub(super) fn new() -> Self {
        Self::default()
    }

    pub(super) fn register_prompt_sink(
        &self,
        session_id: &str,
        tx: mpsc::UnboundedSender<DriverEvent>,
    ) {
        lock(&self.session_sinks).insert(session_id.to_string(), tx);
    }

    pub(super) fn remove_prompt_sink_if_same(
        &self,
        session_id: &str,
        expected: &mpsc::UnboundedSender<DriverEvent>,
    ) {
        let mut guard = lock(&self.session_sinks);
        remove_sink_from_map_if_same(&mut guard, session_id, expected);
    }

    pub(super) fn register_temp_load_sink(
        &self,
        session_id: &str,
    ) -> Option<(
        mpsc::UnboundedSender<DriverEvent>,
        mpsc::UnboundedReceiver<DriverEvent>,
    )> {
        let mut state = lock(&self.persistent_state);
        if state.sinks.contains_key(session_id) {
            return None;
        }
        let (tx, rx) = mpsc::unbounded_channel();
        state.sinks.insert(session_id.to_string(), tx.clone());
        Some((tx, rx))
    }

    pub(super) fn finish_temp_load_sink(
        &self,
        session_id: &str,
        temp: Option<(
            mpsc::UnboundedSender<DriverEvent>,
            mpsc::UnboundedReceiver<DriverEvent>,
        )>,
    ) {
        let Some((tx, mut rx)) = temp else {
            return;
        };
        let mut state = lock(&self.persistent_state);
        remove_sink_from_map_if_same(&mut state.sinks, session_id, &tx);
        drop(tx);
        let mut active_tx = state.sinks.get(session_id).cloned();
        while let Ok(ev) = rx.try_recv() {
            if let Some(ref sink) = active_tx {
                if let Err(err) = sink.send(ev) {
                    remove_sink_from_map_if_same(&mut state.sinks, session_id, sink);
                    active_tx = None;
                    buffer_early_event(&mut state, session_id, err.0);
                }
            } else {
                buffer_early_event(&mut state, session_id, ev);
            }
        }
    }

    pub(super) fn discard_temp_load_sink(
        &self,
        session_id: &str,
        temp: Option<(
            mpsc::UnboundedSender<DriverEvent>,
            mpsc::UnboundedReceiver<DriverEvent>,
        )>,
    ) {
        let Some((tx, _rx)) = temp else {
            return;
        };
        let mut state = lock(&self.persistent_state);
        remove_sink_from_map_if_same(&mut state.sinks, session_id, &tx);
    }

    pub(super) fn subscribe_session(
        &self,
        session_id: &str,
        sender: &Mutex<Option<mpsc::Sender<JsonRpcMessage>>>,
    ) -> mpsc::UnboundedReceiver<DriverEvent> {
        let (tx, rx) = mpsc::unbounded_channel();
        let sender_guard = lock(sender);
        if sender_guard.is_none() {
            return rx;
        }
        let mut state = lock(&self.persistent_state);
        if let Some(events) = state.early_events.remove(session_id) {
            for event in events {
                let _ = tx.send(event);
            }
        }
        state.sinks.insert(session_id.to_string(), tx);
        rx
    }

    pub(super) fn enter_active_prompt(&self, session_id: &str) -> ActivePromptGuard {
        let mut guard = lock(&self.active_prompts);
        *guard.entry(session_id.to_string()).or_insert(0) += 1;
        ActivePromptGuard {
            session_id: session_id.to_string(),
            active_prompts: Arc::clone(&self.active_prompts),
        }
    }

    pub(super) fn remove_session(&self, session_id: &str) {
        lock(&self.session_sinks).remove(session_id);
        let mut state = lock(&self.persistent_state);
        state.sinks.remove(session_id);
        state.early_events.remove(session_id);
        lock(&self.active_prompts).remove(session_id);
    }

    pub(super) fn clear(&self) {
        lock(&self.session_sinks).clear();
        let mut state = lock(&self.persistent_state);
        state.sinks.clear();
        state.early_events.clear();
        lock(&self.active_prompts).clear();
    }

    fn send_or_prune_prompt(
        &self,
        session_id: &str,
        tx: &mpsc::UnboundedSender<DriverEvent>,
        event: DriverEvent,
    ) {
        if tx.send(event).is_err() {
            self.remove_prompt_sink_if_same(session_id, tx);
        }
    }

    fn send_or_prune_persistent(
        &self,
        session_id: &str,
        tx: &mpsc::UnboundedSender<DriverEvent>,
        event: DriverEvent,
    ) {
        if tx.send(event).is_err() {
            let mut state = lock(&self.persistent_state);
            remove_sink_from_map_if_same(&mut state.sinks, session_id, tx);
        }
    }

    pub(super) fn dispatch_to_persistent(&self, session_id: &str, event: DriverEvent) {
        let tx = {
            let mut state = lock(&self.persistent_state);
            if let Some(tx) = state.sinks.get(session_id).cloned() {
                tx
            } else {
                buffer_early_event(&mut state, session_id, event);
                return;
            }
        };
        self.send_or_prune_persistent(session_id, &tx, event);
    }

    pub(super) fn dispatch(&self, session_id: &str, event: DriverEvent) {
        let session_tx = lock(&self.session_sinks).get(session_id).cloned();
        let persistent_tx = {
            let mut state = lock(&self.persistent_state);
            if let Some(ptx) = state.sinks.get(session_id).cloned() {
                Some(ptx)
            } else if session_tx.is_none() {
                buffer_early_event(&mut state, session_id, event);
                return;
            } else {
                None
            }
        };
        match (persistent_tx, session_tx) {
            (Some(ptx), Some(stx)) => {
                self.send_or_prune_persistent(session_id, &ptx, event.clone());
                self.send_or_prune_prompt(session_id, &stx, event);
            }
            (Some(ptx), None) => {
                self.send_or_prune_persistent(session_id, &ptx, event);
            }
            (None, Some(stx)) => self.send_or_prune_prompt(session_id, &stx, event),
            (None, None) => {}
        }
    }

    fn try_send_to_session(
        &self,
        session_id: &str,
        event: DriverEvent,
    ) -> Result<(), Box<DriverEvent>> {
        let session_tx = lock(&self.session_sinks).get(session_id).cloned();
        let persistent_tx = lock(&self.persistent_state).sinks.get(session_id).cloned();
        match (persistent_tx, session_tx) {
            (Some(ptx), Some(stx)) => {
                let p_ok = match ptx.send(event.clone()) {
                    Ok(()) => true,
                    Err(_) => {
                        let mut state = lock(&self.persistent_state);
                        remove_sink_from_map_if_same(&mut state.sinks, session_id, &ptx);
                        false
                    }
                };
                match stx.send(event) {
                    Ok(()) => Ok(()),
                    Err(err) => {
                        self.remove_prompt_sink_if_same(session_id, &stx);
                        if p_ok {
                            Ok(())
                        } else {
                            Err(Box::new(err.0))
                        }
                    }
                }
            }
            (Some(ptx), None) => match ptx.send(event) {
                Ok(()) => Ok(()),
                Err(err) => {
                    let mut state = lock(&self.persistent_state);
                    remove_sink_from_map_if_same(&mut state.sinks, session_id, &ptx);
                    Err(Box::new(err.0))
                }
            },
            (None, Some(stx)) => match stx.send(event) {
                Ok(()) => Ok(()),
                Err(err) => {
                    self.remove_prompt_sink_if_same(session_id, &stx);
                    Err(Box::new(err.0))
                }
            },
            (None, None) => Err(Box::new(event)),
        }
    }

    pub(super) fn dispatch_permission(
        &self,
        session_id: &str,
        parent_session_hint: Option<&str>,
        event: DriverEvent,
    ) -> Result<(), Box<DriverEvent>> {
        let mut event = match self.try_send_to_session(session_id, event) {
            Ok(()) => return Ok(()),
            Err(ev) => *ev,
        };

        if let Some(parent_sid) = parent_session_hint.filter(|p| *p != session_id) {
            match self.try_send_to_session(parent_sid, event) {
                Ok(()) => return Ok(()),
                Err(ev) => event = *ev,
            }
        }

        let live_prompt_sinks: HashSet<String> = lock(&self.session_sinks)
            .iter()
            .filter(|(_, tx)| !tx.is_closed())
            .map(|(k, _)| k.clone())
            .collect();
        let live_persistent_sinks: HashSet<String> = lock(&self.persistent_state)
            .sinks
            .iter()
            .filter(|(_, tx)| !tx.is_closed())
            .map(|(k, _)| k.clone())
            .collect();
        let active_prompt_ids: HashSet<String> = lock(&self.active_prompts)
            .iter()
            .filter(|(_, count)| **count > 0)
            .map(|(k, _)| k.clone())
            .collect();

        let all_live: HashSet<String> = live_prompt_sinks
            .union(&live_persistent_sinks)
            .filter(|sid| sid.as_str() != session_id)
            .cloned()
            .collect();

        let active_candidates: Vec<String> = all_live
            .iter()
            .filter(|sid| live_prompt_sinks.contains(*sid) || active_prompt_ids.contains(*sid))
            .cloned()
            .collect();

        if active_candidates.len() == 1 {
            return self.try_send_to_session(&active_candidates[0], event);
        }

        if active_candidates.is_empty() && all_live.len() == 1 {
            if let Some(only_live) = all_live.into_iter().next() {
                return self.try_send_to_session(&only_live, event);
            }
        }

        Err(Box::new(event))
    }

    pub(super) fn broadcast_error(&self, message: String) {
        let mut sinks: Vec<_> = lock(&self.persistent_state)
            .sinks
            .values()
            .cloned()
            .collect();
        sinks.extend(lock(&self.session_sinks).values().cloned());
        for tx in sinks {
            let _ = tx.send(DriverEvent::Error {
                session_id: None,
                message: message.clone(),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finish_temp_load_sink_bounds_buffered_early_events() {
        let router = SessionRouter::new();
        let temp = router.register_temp_load_sink("s1").expect("temp sink");
        let total = MAX_EARLY_EVENTS_PER_SESSION + 10;
        for i in 0..total {
            router.dispatch_to_persistent(
                "s1",
                DriverEvent::Error {
                    session_id: Some("s1".to_string()),
                    message: format!("ev-{i}"),
                },
            );
        }

        router.finish_temp_load_sink("s1", Some(temp));

        let (sender_tx, sender_rx) = mpsc::channel(1);
        let sender_lock = Mutex::new(Some(sender_tx));
        let mut sub_rx = router.subscribe_session("s1", &sender_lock);
        drop(sender_rx);

        let mut received = Vec::new();
        while let Ok(ev) = sub_rx.try_recv() {
            if let DriverEvent::Error { message, .. } = ev {
                received.push(message);
            }
        }

        assert_eq!(received.len(), MAX_EARLY_EVENTS_PER_SESSION);
        assert_eq!(received.first().map(String::as_str), Some("ev-10"));
        assert_eq!(
            received.last().map(String::as_str),
            Some(format!("ev-{}", total - 1).as_str())
        );
    }

    #[test]
    fn finish_temp_load_sink_forwards_buffered_events_to_concurrent_subscriber() {
        let router = SessionRouter::new();
        let temp = router.register_temp_load_sink("s1").expect("temp sink");
        router.dispatch_to_persistent(
            "s1",
            DriverEvent::StreamChunk {
                session_id: "s1".to_string(),
                text: "replay-1".to_string(),
                parent_tool_use_id: None,
            },
        );
        router.dispatch_to_persistent(
            "s1",
            DriverEvent::StreamChunk {
                session_id: "s1".to_string(),
                text: "replay-2".to_string(),
                parent_tool_use_id: None,
            },
        );

        let (sender_tx, _sender_rx) = mpsc::channel(1);
        let sender_lock = Mutex::new(Some(sender_tx));
        let mut sub_rx = router.subscribe_session("s1", &sender_lock);

        router.finish_temp_load_sink("s1", Some(temp));

        let mut received = Vec::new();
        while let Ok(ev) = sub_rx.try_recv() {
            if let DriverEvent::StreamChunk { text, .. } = ev {
                received.push(text);
            }
        }
        assert_eq!(received, vec!["replay-1", "replay-2"]);
    }
}
