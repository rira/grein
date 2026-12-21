use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use grein_core::model::ThreadStatus;
use grein_core::port::dto::{
    EngineStreamEvent, SubagentSnapshot, SubagentStatus, SubagentTranscriptEntry,
    SubagentTranscriptEntryKind, SubagentTranscriptSnapshot,
};
use tokio::sync::Notify;
use tokio::task::AbortHandle;

use super::EngineRuntime;
use crate::subagent_watch::{
    retention::Layer1TranscriptUpdate, SubagentObserverPort, MAX_SUBAGENTS_PER_THREAD,
};

const SUBAGENT_SWEEP_INTERVAL: Duration = Duration::from_secs(15);

pub(in crate::engine) struct SweepTaskGuard {
    shutdown: Arc<Notify>,
    abort: AbortHandle,
}

impl Drop for SweepTaskGuard {
    fn drop(&mut self) {
        self.shutdown.notify_waiters();
        self.abort.abort();
    }
}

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

    pub(super) fn set_subagent_terminal_ttls_all(&self, done_ttl: Duration, stale_ttl: Duration) {
        *self
            .subagent_ttls
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = (done_ttl, stale_ttl);
        for observer in self.all_observers() {
            observer.set_terminal_ttls(done_ttl, stale_ttl);
        }
    }

    fn is_subagent_running_in_any(
        &self,
        observers: &[Arc<dyn SubagentObserverPort>],
        thread_id: &str,
        subagent_id: &str,
    ) -> bool {
        observers
            .iter()
            .any(|o| o.subagent_status(thread_id, subagent_id) == Some(SubagentStatus::Running))
            || self.layer1_subagent_status(thread_id, subagent_id) == Some(SubagentStatus::Running)
    }

    fn sync_observer_terminals_for_thread(
        &self,
        observers: &[Arc<dyn SubagentObserverPort>],
        thread_id: &str,
    ) {
        let mut terminal_snaps = Vec::new();
        for observer in observers {
            for snap in observer.list_subagents(thread_id) {
                if snap.status != SubagentStatus::Running {
                    terminal_snaps.push(snap);
                }
            }
        }
        if terminal_snaps.is_empty() {
            return;
        }
        let mut store = self
            .layer1_subagents
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        for snap in &terminal_snaps {
            store.sync_terminal_from_observer(thread_id, snap);
        }
    }

    fn sync_all_observer_terminals(&self, observers: &[Arc<dyn SubagentObserverPort>]) {
        let mut terminal_snaps: Vec<(String, SubagentSnapshot)> = Vec::new();
        for observer in observers {
            for (tid, snaps) in observer.list_all_subagents() {
                for snap in snaps {
                    if snap.status != SubagentStatus::Running {
                        terminal_snaps.push((tid.clone(), snap));
                    }
                }
            }
        }
        if terminal_snaps.is_empty() {
            return;
        }
        let mut store = self
            .layer1_subagents
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        for (tid, snap) in &terminal_snaps {
            store.sync_terminal_from_observer(tid, snap);
        }
    }

    pub(super) fn prune_terminal_subagents(&self, thread_id: &str) -> usize {
        let observers = self.all_observers();
        self.sync_observer_terminals_for_thread(&observers, thread_id);
        let mut seen = HashSet::new();
        let mut removed = Vec::new();
        for observer in &observers {
            for id in observer.prune_terminal_subagents(thread_id) {
                if seen.insert(id.clone()) {
                    removed.push(id);
                }
            }
        }
        let layer1_removed = {
            let mut store = self
                .layer1_subagents
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            store.prune_terminal_subagents(thread_id)
        };
        for id in layer1_removed {
            if seen.insert(id.clone()) {
                removed.push(id);
            }
        }
        removed.retain(|id| !self.is_subagent_running_in_any(&observers, thread_id, id));
        let count = removed.len();
        for subagent_id in removed {
            self.emit_tui(EngineStreamEvent::SubagentRemoved {
                thread_id: thread_id.to_string(),
                subagent_id,
            });
        }
        count
    }

    pub(super) fn dismiss_subagent(&self, thread_id: &str, subagent_id: &str) -> bool {
        let observers = self.all_observers();
        self.sync_observer_terminals_for_thread(&observers, thread_id);
        if self.is_subagent_running_in_any(&observers, thread_id, subagent_id) {
            return false;
        }
        let mut any_removed = false;
        for observer in &observers {
            if observer.dismiss_subagent(thread_id, subagent_id) {
                any_removed = true;
            }
        }
        let layer1_removed = {
            let mut store = self
                .layer1_subagents
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            store.dismiss_subagent(thread_id, subagent_id)
        };
        if any_removed || layer1_removed {
            self.emit_tui(EngineStreamEvent::SubagentRemoved {
                thread_id: thread_id.to_string(),
                subagent_id: subagent_id.to_string(),
            });
            true
        } else {
            false
        }
    }

    pub(super) fn dismiss_terminal_subagents(&self, thread_id: &str) -> usize {
        self.prune_terminal_subagents(thread_id)
    }

    pub(super) fn evict_expired_terminal_subagents(&self) -> usize {
        let (done_ttl, stale_ttl) = *self
            .subagent_ttls
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let observers = self.all_observers();
        self.sync_all_observer_terminals(&observers);
        let mut seen = HashSet::new();
        let mut evicted = Vec::new();
        for observer in &observers {
            for (tid, id) in observer.evict_expired_terminal_subagents(done_ttl, stale_ttl) {
                if seen.insert((tid.clone(), id.clone())) {
                    evicted.push((tid, id));
                }
            }
        }
        let layer1_evicted = {
            let mut store = self
                .layer1_subagents
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            store.evict_expired_terminal_subagents(done_ttl, stale_ttl)
        };
        for (tid, id) in layer1_evicted {
            if seen.insert((tid.clone(), id.clone())) {
                evicted.push((tid, id));
            }
        }
        evicted.retain(|(tid, id)| !self.is_subagent_running_in_any(&observers, tid, id));
        let count = evicted.len();
        for (thread_id, subagent_id) in evicted {
            self.emit_tui(EngineStreamEvent::SubagentRemoved {
                thread_id,
                subagent_id,
            });
        }
        count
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
        self.sync_observer_terminals_for_thread(&observers, thread_id);
        let quiet_threshold = *self
            .subagent_stale_quiet_threshold
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let layer1_updates = {
            let mut store = self
                .layer1_subagents
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            store.reconcile_parent_idle_excluding(
                thread_id,
                force_cancel,
                quiet_threshold,
                &observer_managed,
            )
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

    pub(super) fn reconcile_stale_scope_sessions(
        &self,
        provider_id: &str,
        scope_key: &str,
        live_gen: u64,
        thread_id: &str,
    ) {
        let evicted = if let Ok(mut state) = self.lock() {
            let mut removed = super::providers::prune_evicted_sessions_locked(&mut state, |s| {
                (s.provider_id == provider_id
                    && s.driver_scope_key == scope_key
                    && s.driver_gen != live_gen)
                    || s.cmd_tx.is_closed()
            });
            let is_stale_current = state.active_acp_sessions.get(thread_id).is_some_and(|s| {
                s.provider_id != provider_id
                    || s.driver_scope_key != scope_key
                    || s.driver_gen != live_gen
                    || s.cmd_tx.is_closed()
            });
            if is_stale_current {
                if let Some(session) = state.active_acp_sessions.remove(thread_id) {
                    EngineRuntime::prune_pending_permissions_locked(
                        &mut state,
                        Some(thread_id),
                        Some(&session.session_id),
                    );
                    removed.push(thread_id.to_string());
                }
            }
            removed
        } else {
            Vec::new()
        };
        let mut seen = HashSet::new();
        for tid in evicted {
            if seen.insert(tid.clone()) {
                self.reconcile_parent_idle(&tid, true);
            }
        }
    }

    pub(super) fn collect_busy_thread_ids(&self) -> HashSet<String> {
        let mut busy = HashSet::new();
        for tid in self.in_flight_turns.active_thread_ids() {
            busy.insert(tid);
        }
        for tid in self.thread_locks.busy_thread_ids() {
            busy.insert(tid);
        }
        for tid in self.turn_queues.busy_thread_ids() {
            busy.insert(tid);
        }
        if let Ok(state) = self.lock() {
            for rec in state.pending_permissions.values() {
                busy.insert(rec.thread_id.clone());
            }
        }
        if let Ok(threads) = self.storage.list_threads() {
            for t in threads {
                if matches!(
                    t.status,
                    ThreadStatus::Streaming
                        | ThreadStatus::Executing
                        | ThreadStatus::PermissionRequired
                        | ThreadStatus::AwaitingInput
                ) {
                    busy.insert(t.id.0.to_string());
                }
            }
        }
        busy
    }

    pub(super) fn sweep_idle_and_expired_subagents(&self, busy_threads: &HashSet<String>) {
        let observers = self.all_observers();
        let mut running_threads = HashSet::new();
        for observer in &observers {
            for (tid, snaps) in observer.list_all_subagents() {
                if snaps.iter().any(|s| s.status == SubagentStatus::Running) {
                    running_threads.insert(tid);
                }
            }
        }
        {
            let store = self
                .layer1_subagents
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            for (tid, snaps) in store.list_all() {
                if snaps.iter().any(|s| s.status == SubagentStatus::Running) {
                    running_threads.insert(tid);
                }
            }
        }
        for thread_id in running_threads {
            if !busy_threads.contains(&thread_id) {
                self.reconcile_parent_idle(&thread_id, false);
            }
        }
        self.evict_expired_terminal_subagents();
    }

    pub(super) fn start_subagent_sweep(self: &Arc<Self>) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let weak_rt = Arc::downgrade(self);
        let shutdown = Arc::new(Notify::new());
        let shutdown_rx = Arc::clone(&shutdown);
        let join = handle.spawn(async move {
            let mut interval = tokio::time::interval(SUBAGENT_SWEEP_INTERVAL);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            interval.tick().await;
            loop {
                tokio::select! {
                    biased;
                    _ = shutdown_rx.notified() => break,
                    _ = interval.tick() => {
                        let Some(rt) = weak_rt.upgrade() else {
                            break;
                        };
                        let busy_threads = rt.collect_busy_thread_ids();
                        rt.sweep_idle_and_expired_subagents(&busy_threads);
                    }
                }
            }
        });
        if let Ok(mut guard) = self.subagent_sweep_guard.lock() {
            *guard = Some(SweepTaskGuard {
                shutdown,
                abort: join.abort_handle(),
            });
        }
    }

    pub(super) fn stop_subagent_sweep(&self) {
        if let Ok(mut guard) = self.subagent_sweep_guard.lock() {
            guard.take();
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
        self.evict_expired_terminal_subagents();
        let observers = self.all_observers();
        let mut merged: HashMap<String, Vec<SubagentSnapshot>> = HashMap::new();
        let mut seen: HashMap<String, HashSet<String>> = HashMap::new();
        let mut terminal_to_sync: Vec<(String, SubagentSnapshot)> = Vec::new();

        for observer in &observers {
            for (tid, snaps) in observer.list_all_subagents() {
                let tid_seen = seen.entry(tid.clone()).or_default();
                let list = merged.entry(tid.clone()).or_default();
                for snap in snaps {
                    if snap.status != SubagentStatus::Running {
                        terminal_to_sync.push((tid.clone(), snap.clone()));
                    }
                    if tid_seen.insert(snap.id.clone()) {
                        list.push(snap);
                    }
                }
            }
        }

        let layer1 = {
            let mut store = self
                .layer1_subagents
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            for (tid, snap) in &terminal_to_sync {
                store.sync_terminal_from_observer(tid, snap);
            }
            store.list_all()
        };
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
                    s.status != SubagentStatus::Running,
                    Reverse(s.completed_at_ms.unwrap_or(s.started_at_ms)),
                    Reverse(s.started_at_ms),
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
