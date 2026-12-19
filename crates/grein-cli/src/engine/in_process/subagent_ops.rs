use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use grein_core::port::dto::{
    EngineStreamEvent, SubagentSnapshot, SubagentStatus, SubagentTranscriptEntry,
    SubagentTranscriptEntryKind, SubagentTranscriptSnapshot,
};

use super::EngineRuntime;
use crate::subagent_watch::{
    retention::Layer1TranscriptUpdate, SubagentObserverPort, MAX_SUBAGENTS_PER_THREAD,
};

impl EngineRuntime {
    fn all_observers(&self) -> Vec<Arc<dyn SubagentObserverPort>> {
        let mut observers = Vec::with_capacity(1 + self.driver_registry.provider_order.len());
        observers.push(Arc::clone(&self.subagent_observer));
        for id in &self.driver_registry.provider_order {
            if let Some(p) = self.driver_registry.get(id) {
                if !Arc::ptr_eq(&p.subagent_observer, &self.subagent_observer) {
                    observers.push(Arc::clone(&p.subagent_observer));
                }
            }
        }
        observers
    }

    pub(super) fn record_layer1_subagent(&self, thread_id: &str, snapshot: SubagentSnapshot) {
        let evicted = {
            let mut store = self
                .layer1_subagents
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            store.upsert(thread_id, snapshot)
        };
        for subagent_id in evicted {
            self.emit_tui(EngineStreamEvent::SubagentRemoved {
                thread_id: thread_id.to_string(),
                subagent_id,
            });
        }
    }

    pub(super) fn emit_layer1_transcript_update(
        &self,
        thread_id: &str,
        subagent_id: &str,
        update: Option<Layer1TranscriptUpdate>,
    ) {
        let Some(u) = update else {
            return;
        };
        let mut linked_in_observer = false;
        for observer in self.all_observers() {
            observer.note_layer1_transcript_seq(thread_id, subagent_id, u.seq);
            if observer.has_linked_transcript(thread_id, subagent_id) {
                linked_in_observer = true;
            }
        }
        if linked_in_observer {
            return;
        }
        self.emit_tui(EngineStreamEvent::SubagentTranscriptUpdated {
            thread_id: thread_id.to_string(),
            subagent_id: subagent_id.to_string(),
            seq: u.seq,
            entries: u.entries,
            replace: u.replace,
            has_rich_log: u.has_rich_log,
        });
    }

    pub(super) fn record_layer1_initial_prompt(
        &self,
        thread_id: &str,
        subagent_id: &str,
        prompt: &str,
        timestamp_ms: Option<u64>,
    ) {
        let update = {
            let mut store = self
                .layer1_subagents
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            store.record_initial_prompt(thread_id, subagent_id, prompt, timestamp_ms)
        };
        self.emit_layer1_transcript_update(thread_id, subagent_id, update);
    }

    pub(super) fn append_layer1_transcript_entry(
        &self,
        thread_id: &str,
        subagent_id: &str,
        entry: SubagentTranscriptEntry,
    ) {
        let update = {
            let mut store = self
                .layer1_subagents
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            store.append_entry(thread_id, subagent_id, entry)
        };
        self.emit_layer1_transcript_update(thread_id, subagent_id, update);
    }

    #[allow(dead_code)]
    pub(super) fn append_layer1_text_delta(
        &self,
        thread_id: &str,
        subagent_id: &str,
        kind: SubagentTranscriptEntryKind,
        title: &str,
        delta: &str,
        timestamp_ms: Option<u64>,
    ) {
        let update = {
            let mut store = self
                .layer1_subagents
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            store.append_text_delta(thread_id, subagent_id, kind, title, delta, timestamp_ms)
        };
        self.emit_layer1_transcript_update(thread_id, subagent_id, update);
    }

    pub(super) fn clear_thread_subagents_from_all_observers(&self, thread_id: &str) {
        let observers = self.all_observers();
        let mut observer_managed = HashSet::new();
        for observer in &observers {
            for snap in observer.list_subagents(thread_id) {
                observer_managed.insert(snap.id);
            }
            observer.clear_thread_subagents(thread_id);
        }
        let removed_ids = {
            let mut store = self
                .layer1_subagents
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            store.clear_thread(thread_id)
        };
        for subagent_id in removed_ids {
            if observer_managed.contains(&subagent_id) {
                continue;
            }
            self.emit_tui(EngineStreamEvent::SubagentRemoved {
                thread_id: thread_id.to_string(),
                subagent_id,
            });
        }
    }

    pub(super) fn clear_layer1_thread(&self, thread_id: &str) {
        let removed_ids = {
            let mut store = self
                .layer1_subagents
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            store.clear_thread(thread_id)
        };
        for subagent_id in removed_ids {
            self.emit_tui(EngineStreamEvent::SubagentRemoved {
                thread_id: thread_id.to_string(),
                subagent_id,
            });
        }
    }

    pub(super) fn set_subagent_stale_quiet_threshold_all(&self, threshold: Duration) {
        *self
            .subagent_stale_quiet_threshold
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = threshold;
        for observer in self.all_observers() {
            observer.set_stale_quiet_threshold(threshold);
        }
    }

    pub(super) fn reconcile_parent_idle(&self, thread_id: &str, force_cancel: bool) {
        let observers = self.all_observers();
        let mut observer_managed = HashSet::new();
        for observer in &observers {
            for snap in observer.list_subagents(thread_id) {
                observer_managed.insert(snap.id);
            }
        }
        let mut seen_ids = HashSet::new();
        let mut updated = Vec::new();
        for observer in &observers {
            for snap in observer.reconcile_parent_idle(thread_id, force_cancel) {
                if seen_ids.insert(snap.id.clone()) {
                    updated.push(snap);
                }
            }
        }
        let quiet_threshold = *self
            .subagent_stale_quiet_threshold
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let layer1_updates = {
            let mut store = self
                .layer1_subagents
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            store.reconcile_parent_idle(thread_id, force_cancel, quiet_threshold)
        };
        for snap in layer1_updates {
            if observer_managed.contains(&snap.id) {
                continue;
            }
            if seen_ids.insert(snap.id.clone()) {
                updated.push(snap);
            }
        }
        for subagent in updated {
            self.emit_tui(EngineStreamEvent::SubagentUpdated {
                thread_id: thread_id.to_string(),
                subagent,
            });
        }
    }

    pub(super) fn layer1_subagent_status(
        &self,
        thread_id: &str,
        subagent_id: &str,
    ) -> Option<SubagentStatus> {
        self.layer1_subagents
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .subagent_status(thread_id, subagent_id)
    }

    pub(super) fn list_all_subagents(&self) -> HashMap<String, Vec<SubagentSnapshot>> {
        let mut merged: HashMap<String, Vec<SubagentSnapshot>> = HashMap::new();
        let mut seen: HashMap<String, HashSet<String>> = HashMap::new();

        for observer in self.all_observers() {
            for (tid, snaps) in observer.list_all_subagents() {
                let tid_seen = seen.entry(tid.clone()).or_default();
                let list = merged.entry(tid).or_default();
                for snap in snaps {
                    if tid_seen.insert(snap.id.clone()) {
                        list.push(snap);
                    }
                }
            }
        }

        let layer1 = self
            .layer1_subagents
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .list_all();
        for (tid, snaps) in layer1 {
            let tid_seen = seen.entry(tid.clone()).or_default();
            let list = merged.entry(tid).or_default();
            for snap in snaps {
                if tid_seen.insert(snap.id.clone()) {
                    list.push(snap);
                }
            }
        }

        for list in merged.values_mut() {
            list.sort_by_key(|s| {
                (
                    u8::from(s.status != SubagentStatus::Running),
                    std::cmp::Reverse(s.started_at_ms),
                )
            });
            list.truncate(MAX_SUBAGENTS_PER_THREAD);
        }
        merged.retain(|_, v| !v.is_empty());
        merged
    }

    pub(super) async fn subagent_transcript(
        &self,
        thread_id: &str,
        subagent_id: &str,
    ) -> Option<SubagentTranscriptSnapshot> {
        let mut fallback_obs: Option<SubagentTranscriptSnapshot> = None;
        for observer in self.all_observers() {
            if let Some(snap) = observer.subagent_transcript(thread_id, subagent_id).await {
                if snap.has_rich_log {
                    return Some(snap);
                }
                if fallback_obs.is_none() {
                    fallback_obs = Some(snap);
                }
            }
        }
        let layer1 = self
            .layer1_subagents
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .synthesize_transcript(thread_id, subagent_id);
        match (layer1, fallback_obs) {
            (Some(l1), _) if l1.has_rich_log => Some(l1),
            (_, Some(obs)) => Some(obs),
            (Some(l1), None) => Some(l1),
            (None, None) => None,
        }
    }
}
