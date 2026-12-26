use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};

use tokio::sync::mpsc;

use super::lock;
use super::protocol::{DriverEvent, JsonRpcMessage};

const MAX_EARLY_EVENTS_PER_SESSION: usize = 64;
const MAX_TEMP_LOAD_EVENTS_PER_SESSION: usize = 256;

type SinkMap = HashMap<String, mpsc::UnboundedSender<DriverEvent>>;
pub(super) type SessionSinkMap = Arc<Mutex<SinkMap>>;

#[derive(Default)]
pub(super) struct PersistentSinkState {
    pub(super) sinks: SinkMap,
    pub(super) early_events: HashMap<String, VecDeque<DriverEvent>>,
    pub(super) temp_loads: HashMap<String, (u64, VecDeque<DriverEvent>)>,
    pub(super) next_temp_token: u64,
    pub(super) aliases: HashMap<String, String>,
}

fn resolve_alias_locked(aliases: &HashMap<String, String>, session_id: &str) -> String {
    let mut current = session_id;
    for _ in 0..8 {
        match aliases.get(current) {
            Some(next) if next != current => current = next.as_str(),
            _ => break,
        }
    }
    current.to_string()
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
        if let Some(idx) = queue
            .iter()
            .position(|ev| !matches!(ev, DriverEvent::PromptCompleted { .. } | DriverEvent::Error { .. }))
        {
            queue.remove(idx);
        } else {
            queue.pop_front();
        }
    }
    queue.push_back(event);
}

fn buffer_temp_or_early(state: &mut PersistentSinkState, session_id: &str, event: DriverEvent) {
    if !matches!(&event, DriverEvent::PromptCompleted { .. }) {
        if let Some((_, queue)) = state.temp_loads.get_mut(session_id) {
            if queue.len() >= MAX_TEMP_LOAD_EVENTS_PER_SESSION {
                queue.pop_front();
            }
            queue.push_back(event);
            return;
        }
    }
    buffer_early_event(state, session_id, event);
}

fn deliver_or_buffer(
    state: &mut PersistentSinkState,
    session_id: &str,
    events: impl IntoIterator<Item = DriverEvent>,
) {
    if let Some(sink) = state.sinks.get(session_id).cloned() {
        let mut overflow: Option<VecDeque<DriverEvent>> = None;
        for ev in events {
            if let Some(ref mut queue) = overflow {
                queue.push_back(ev);
            } else if let Err(err) = sink.send(ev) {
                remove_sink_from_map_if_same(&mut state.sinks, session_id, &sink);
                let mut queue = VecDeque::new();
                queue.push_back(err.0);
                overflow = Some(queue);
            }
        }
        if let Some(remaining) = overflow {
            for ev in remaining {
                buffer_early_event(state, session_id, ev);
            }
        }
    } else {
        for ev in events {
            buffer_early_event(state, session_id, ev);
        }
    }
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

    fn resolve_session_id(&self, session_id: &str) -> String {
        let state = lock(&self.persistent_state);
        resolve_alias_locked(&state.aliases, session_id)
    }

    pub(super) fn alias_session(&self, alias_session_id: &str, target_session_id: &str) {
        let alias = alias_session_id.trim();
        let target = target_session_id.trim();
        if alias.is_empty() || target.is_empty() || alias == target {
            return;
        }
        let mut state = lock(&self.persistent_state);
        let canonical_target = resolve_alias_locked(&state.aliases, target);
        if canonical_target == alias {
            return;
        }
        state
            .aliases
            .insert(alias.to_string(), canonical_target.clone());
        if let Some((_, temp_events)) = state.temp_loads.remove(alias) {
            if let Some((_, target_temp)) = state.temp_loads.get_mut(&canonical_target) {
                for ev in temp_events {
                    if target_temp.len() >= MAX_TEMP_LOAD_EVENTS_PER_SESSION {
                        target_temp.pop_front();
                    }
                    target_temp.push_back(ev);
                }
            } else {
                deliver_or_buffer(&mut state, &canonical_target, temp_events);
            }
        }
        if let Some(events) = state.early_events.remove(alias) {
            deliver_or_buffer(&mut state, &canonical_target, events);
        }
        if state.sinks.contains_key(&canonical_target) {
            if let Some(existing) = state.early_events.remove(&canonical_target) {
                deliver_or_buffer(&mut state, &canonical_target, existing);
            }
        }
    }

    pub(super) fn register_prompt_sink(
        &self,
        session_id: &str,
        tx: mpsc::UnboundedSender<DriverEvent>,
    ) {
        let canonical = self.resolve_session_id(session_id);
        lock(&self.session_sinks).insert(canonical, tx);
    }

    pub(super) fn remove_prompt_sink_if_same(
        &self,
        session_id: &str,
        expected: &mpsc::UnboundedSender<DriverEvent>,
    ) {
        let canonical = self.resolve_session_id(session_id);
        let mut guard = lock(&self.session_sinks);
        remove_sink_from_map_if_same(&mut guard, &canonical, expected);
    }

    pub(super) fn register_temp_load_sink(&self, session_id: &str) -> Option<u64> {
        let mut state = lock(&self.persistent_state);
        let canonical = resolve_alias_locked(&state.aliases, session_id);
        if state.sinks.contains_key(&canonical) || state.temp_loads.contains_key(&canonical) {
            return None;
        }
        state.next_temp_token = state.next_temp_token.wrapping_add(1);
        let token = state.next_temp_token;
        state.temp_loads.insert(canonical, (token, VecDeque::new()));
        Some(token)
    }

    pub(super) fn finish_temp_load_sink(&self, session_id: &str, temp: Option<u64>) {
        let Some(token) = temp else {
            return;
        };
        let mut state = lock(&self.persistent_state);
        let canonical = resolve_alias_locked(&state.aliases, session_id);
        let matches_token = state
            .temp_loads
            .get(&canonical)
            .is_some_and(|(stored, _)| *stored == token);
        if !matches_token {
            return;
        }
        let Some((_, events)) = state.temp_loads.remove(&canonical) else {
            return;
        };
        if state.sinks.contains_key(&canonical) {
            deliver_or_buffer(&mut state, &canonical, events);
            if let Some(existing_early) = state.early_events.remove(&canonical) {
                deliver_or_buffer(&mut state, &canonical, existing_early);
            }
        } else {
            let existing_early = state.early_events.remove(&canonical).unwrap_or_default();
            deliver_or_buffer(&mut state, &canonical, events.into_iter().chain(existing_early));
        }
    }

    pub(super) fn discard_temp_load_sink(&self, session_id: &str, temp: Option<u64>) {
        let Some(token) = temp else {
            return;
        };
        let mut state = lock(&self.persistent_state);
        let canonical = resolve_alias_locked(&state.aliases, session_id);
        let matches_token = state
            .temp_loads
            .get(&canonical)
            .is_some_and(|(stored, _)| *stored == token);
        if matches_token {
            state.temp_loads.remove(&canonical);
        }
    }

    #[cfg(test)]
    pub(super) fn temp_load_count(&self) -> usize {
        lock(&self.persistent_state).temp_loads.len()
    }

    #[cfg(test)]
    pub(super) fn has_persistent_sink(&self, session_id: &str) -> bool {
        let state = lock(&self.persistent_state);
        let canonical = resolve_alias_locked(&state.aliases, session_id);
        state.sinks.contains_key(&canonical)
    }

    #[cfg(test)]
    pub(super) fn has_prompt_sink(&self, session_id: &str) -> bool {
        let canonical = self.resolve_session_id(session_id);
        lock(&self.session_sinks).contains_key(&canonical)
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
        let canonical = resolve_alias_locked(&state.aliases, session_id);
        if canonical != session_id {
            if let Some(events) = state.early_events.remove(session_id) {
                for event in events {
                    let _ = tx.send(event);
                }
            }
        }
        if let Some(events) = state.early_events.remove(&canonical) {
            for event in events {
                let _ = tx.send(event);
            }
        }
        state.sinks.insert(canonical, tx);
        rx
    }

    pub(super) fn enter_active_prompt(&self, session_id: &str) -> ActivePromptGuard {
        let canonical = self.resolve_session_id(session_id);
        let mut guard = lock(&self.active_prompts);
        *guard.entry(canonical.clone()).or_insert(0) += 1;
        ActivePromptGuard {
            session_id: canonical,
            active_prompts: Arc::clone(&self.active_prompts),
        }
    }

    pub(super) fn remove_session(&self, session_id: &str) {
        let mut ids_to_remove = HashSet::new();
        ids_to_remove.insert(session_id.to_string());
        {
            let mut state = lock(&self.persistent_state);
            let canonical = resolve_alias_locked(&state.aliases, session_id);
            ids_to_remove.insert(canonical.clone());
            let matching_aliases: Vec<String> = state
                .aliases
                .iter()
                .filter(|(k, v)| {
                    *k == session_id
                        || *k == &canonical
                        || *v == session_id
                        || *v == &canonical
                        || resolve_alias_locked(&state.aliases, k) == canonical
                })
                .map(|(k, _)| k.clone())
                .collect();
            for k in matching_aliases {
                state.aliases.remove(&k);
                ids_to_remove.insert(k);
            }
            for id in &ids_to_remove {
                state.sinks.remove(id);
                state.early_events.remove(id);
                state.temp_loads.remove(id);
            }
        }
        let mut s_sinks = lock(&self.session_sinks);
        let mut a_prompts = lock(&self.active_prompts);
        for id in &ids_to_remove {
            s_sinks.remove(id);
            a_prompts.remove(id);
        }
    }

    pub(super) fn clear(&self) {
        lock(&self.session_sinks).clear();
        let mut state = lock(&self.persistent_state);
        state.sinks.clear();
        state.early_events.clear();
        state.temp_loads.clear();
        state.aliases.clear();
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
        if let Err(err) = tx.send(event) {
            let mut state = lock(&self.persistent_state);
            remove_sink_from_map_if_same(&mut state.sinks, session_id, tx);
            deliver_or_buffer(&mut state, session_id, [err.0]);
        }
    }

    pub(super) fn dispatch_to_persistent(&self, session_id: &str, event: DriverEvent) {
        let (canonical, tx) = {
            let mut state = lock(&self.persistent_state);
            let canonical = resolve_alias_locked(&state.aliases, session_id);
            if let Some(tx) = state.sinks.get(&canonical).cloned() {
                (canonical, tx)
            } else {
                buffer_temp_or_early(&mut state, &canonical, event);
                return;
            }
        };
        self.send_or_prune_persistent(&canonical, &tx, event);
    }

    pub(super) fn dispatch(&self, session_id: &str, event: DriverEvent) {
        let canonical = self.resolve_session_id(session_id);
        let session_tx = lock(&self.session_sinks).get(&canonical).cloned();
        let persistent_tx = {
            let mut state = lock(&self.persistent_state);
            if let Some(ptx) = state.sinks.get(&canonical).cloned() {
                Some(ptx)
            } else if session_tx.is_none() {
                buffer_temp_or_early(&mut state, &canonical, event);
                return;
            } else {
                None
            }
        };
        match (persistent_tx, session_tx) {
            (Some(ptx), Some(stx)) => {
                self.send_or_prune_persistent(&canonical, &ptx, event.clone());
                self.send_or_prune_prompt(&canonical, &stx, event);
            }
            (Some(ptx), None) => {
                self.send_or_prune_persistent(&canonical, &ptx, event);
            }
            (None, Some(stx)) => self.send_or_prune_prompt(&canonical, &stx, event),
            (None, None) => {}
        }
    }

    fn try_send_to_session(
        &self,
        session_id: &str,
        event: DriverEvent,
    ) -> Result<(), Box<DriverEvent>> {
        let canonical = self.resolve_session_id(session_id);
        let session_tx = lock(&self.session_sinks).get(&canonical).cloned();
        let persistent_tx = lock(&self.persistent_state).sinks.get(&canonical).cloned();
        match (persistent_tx, session_tx) {
            (Some(ptx), Some(stx)) => {
                let p_ok = match ptx.send(event.clone()) {
                    Ok(()) => true,
                    Err(_) => {
                        let mut state = lock(&self.persistent_state);
                        remove_sink_from_map_if_same(&mut state.sinks, &canonical, &ptx);
                        false
                    }
                };
                match stx.send(event) {
                    Ok(()) => Ok(()),
                    Err(err) => {
                        self.remove_prompt_sink_if_same(&canonical, &stx);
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
                    remove_sink_from_map_if_same(&mut state.sinks, &canonical, &ptx);
                    Err(Box::new(err.0))
                }
            },
            (None, Some(stx)) => match stx.send(event) {
                Ok(()) => Ok(()),
                Err(err) => {
                    self.remove_prompt_sink_if_same(&canonical, &stx);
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

        let canonical_session_id = self.resolve_session_id(session_id);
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

        if active_prompt_ids.contains(&canonical_session_id) {
            return Err(Box::new(event));
        }

        let all_live: HashSet<String> = live_prompt_sinks
            .union(&live_persistent_sinks)
            .filter(|sid| sid.as_str() != canonical_session_id)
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
