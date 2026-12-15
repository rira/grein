use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use grein_core::port::dto::{
    EngineStreamEvent, SubagentSnapshot, SubagentStatus, SubagentTranscriptSnapshot,
};

use super::EngineRuntime;
use crate::subagent_watch::{SubagentObserverPort, MAX_SUBAGENTS_PER_THREAD};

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

    pub(super) fn clear_thread_subagents_from_all_observers(&self, thread_id: &str) {
        for observer in self.all_observers() {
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
        let mut seen_ids = HashSet::new();
        let mut updated = Vec::new();
        for observer in self.all_observers() {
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
        for observer in self.all_observers() {
            if let Some(snap) = observer.subagent_transcript(thread_id, subagent_id).await {
                return Some(snap);
            }
        }
        self.layer1_subagents
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .synthesize_transcript(thread_id, subagent_id)
    }
}
