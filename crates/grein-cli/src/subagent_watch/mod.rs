use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use grein_core::port::dto::{
    EngineStreamEvent, SubagentSnapshot, SubagentStatus, SubagentTranscriptSnapshot,
};
use tokio::sync::Notify;

pub(crate) mod claude_observer;
mod claude_parser;
mod parser;
pub(crate) mod retention;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_claude_observer;
#[cfg(test)]
mod tests_hardening;
#[cfg(test)]
mod tests_rev_observers;
pub(crate) mod transcript;
mod watcher_poll;

pub use claude_observer::ClaudeSubagentObserver;
pub use parser::{extract_created_subagent, shorten_model_name, DiscoveredSubagent};
pub use retention::MAX_SUBAGENTS_PER_THREAD;

use parser::{child_transcript_path, subagent_key};
#[cfg(test)]
use parser::{scan_brain_dir_candidates, MAX_BRAIN_DIR_ENTRIES};
use retention::{now_epoch_ms, retention_sort_key};
use watcher_poll::{
    dismiss_watcher_subagent_locked, enforce_thread_retention_locked, evict_watcher_expired_locked,
    prune_watcher_terminal_locked, remove_watcher_entry_locked, TrackedEntry, WatcherShared,
    WatcherState,
};

const DEFAULT_POLL_INTERVAL: Duration = Duration::from_millis(500);
pub const DEFAULT_STALE_QUIET_THRESHOLD: Duration = Duration::from_secs(60);

pub type EventEmitter = Arc<dyn Fn(EngineStreamEvent) + Send + Sync>;

/// Outbound port for observing subagent lifecycles spawned by an agent turn.
#[async_trait::async_trait]
pub trait SubagentObserverPort: Send + Sync {
    fn attach_emitter(&self, emit: EventEmitter);

    fn register_subagent(&self, thread_id: &str, snapshot: SubagentSnapshot);

    fn ingest_tool_output(&self, thread_id: &str, subagent_id: &str, output: &str);

    fn update_activity_if_unlinked(&self, thread_id: &str, subagent_id: &str, activity: &str);

    fn is_confirmed_running(&self, thread_id: &str, subagent_id: &str) -> bool;

    fn mark_terminal(
        &self,
        thread_id: &str,
        subagent_id: &str,
        status: SubagentStatus,
        activity: Option<String>,
    );

    fn clear_thread(&self, thread_id: &str);

    fn clear_thread_subagents(&self, thread_id: &str) {
        self.clear_thread(thread_id);
    }

    fn bind_thread_session(&self, _thread_id: &str, _session_id: &str, _cwd: Option<&str>) {}

    fn poll_now(&self) {}

    fn subagent_status(&self, _thread_id: &str, _subagent_id: &str) -> Option<SubagentStatus> {
        None
    }

    fn list_subagents(&self, _thread_id: &str) -> Vec<SubagentSnapshot> {
        Vec::new()
    }

    fn list_all_subagents(&self) -> HashMap<String, Vec<SubagentSnapshot>> {
        HashMap::new()
    }

    fn set_stale_quiet_threshold(&self, _threshold: Duration) {}

    fn reconcile_parent_idle(
        &self,
        _thread_id: &str,
        _force_cancel: bool,
    ) -> Vec<SubagentSnapshot> {
        Vec::new()
    }

    async fn subagent_transcript(
        &self,
        _thread_id: &str,
        _subagent_id: &str,
    ) -> Option<SubagentTranscriptSnapshot> {
        None
    }

    fn accepts_claude_subagents(&self) -> bool {
        false
    }

    fn note_subagent_prompt(&self, _thread_id: &str, _subagent_id: &str, _prompt: &str) {}

    fn note_layer1_transcript_seq(&self, _thread_id: &str, _subagent_id: &str, _seq: u64) {}

    fn has_linked_transcript(&self, _thread_id: &str, _subagent_id: &str) -> bool {
        false
    }

    fn prune_terminal_subagents(&self, _thread_id: &str) -> Vec<String> {
        Vec::new()
    }

    fn evict_expired_terminal_subagents(
        &self,
        _done_ttl: Duration,
        _stale_ttl: Duration,
    ) -> Vec<(String, String)> {
        Vec::new()
    }

    fn dismiss_subagent(&self, _thread_id: &str, _subagent_id: &str) -> bool {
        false
    }

    fn dismiss_terminal_subagents(&self, _thread_id: &str) -> Vec<String> {
        Vec::new()
    }

    fn set_terminal_ttls(&self, _done_ttl: Duration, _stale_ttl: Duration) {}

    fn shutdown(&self);
}

/// No-op [`SubagentObserverPort`] for agent backends without external subagent transcript files.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopSubagentObserver;

impl NoopSubagentObserver {
    pub fn new() -> Self {
        Self
    }
}

#[async_trait::async_trait]
impl SubagentObserverPort for NoopSubagentObserver {
    fn attach_emitter(&self, _emit: EventEmitter) {}

    fn register_subagent(&self, _thread_id: &str, _snapshot: SubagentSnapshot) {}

    fn ingest_tool_output(&self, _thread_id: &str, _subagent_id: &str, _output: &str) {}

    fn update_activity_if_unlinked(&self, _thread_id: &str, _subagent_id: &str, _activity: &str) {}

    fn is_confirmed_running(&self, _thread_id: &str, _subagent_id: &str) -> bool {
        false
    }

    fn mark_terminal(
        &self,
        _thread_id: &str,
        _subagent_id: &str,
        _status: SubagentStatus,
        _activity: Option<String>,
    ) {
    }

    fn clear_thread(&self, _thread_id: &str) {}

    fn shutdown(&self) {}
}

/// Read-only Layer-2 tailer over `~/.gemini/antigravity-cli/brain` transcripts.
pub struct SubagentWatcher {
    shared: Arc<WatcherShared>,
    #[cfg(test)]
    pub(in crate::subagent_watch) state: Arc<Mutex<WatcherState>>,
}

pub type AntigravityBrainObserver = SubagentWatcher;

fn noop_emitter() -> EventEmitter {
    Arc::new(|_| {})
}

impl SubagentWatcher {
    pub fn default_brain_root() -> Option<PathBuf> {
        std::env::var_os("HOME").map(|home| {
            PathBuf::from(home)
                .join(".gemini")
                .join("antigravity-cli")
                .join("brain")
        })
    }

    pub fn unattached(brain_root: PathBuf) -> Arc<Self> {
        Self::with_timings(
            brain_root,
            noop_emitter(),
            DEFAULT_POLL_INTERVAL,
            Duration::ZERO,
        )
    }

    pub fn with_timings_unattached(
        brain_root: PathBuf,
        poll_interval: Duration,
        removal_delay: Duration,
    ) -> Arc<Self> {
        Self::with_timings(brain_root, noop_emitter(), poll_interval, removal_delay)
    }

    pub fn new(brain_root: PathBuf, emit: EventEmitter) -> Arc<Self> {
        Self::with_timings(brain_root, emit, DEFAULT_POLL_INTERVAL, Duration::ZERO)
    }

    pub fn with_timings(
        brain_root: PathBuf,
        emit: EventEmitter,
        poll_interval: Duration,
        _legacy_removal_delay: Duration,
    ) -> Arc<Self> {
        Self::with_quiet_threshold(
            brain_root,
            emit,
            poll_interval,
            DEFAULT_STALE_QUIET_THRESHOLD,
        )
    }

    pub fn with_quiet_threshold(
        brain_root: PathBuf,
        emit: EventEmitter,
        poll_interval: Duration,
        stale_quiet_threshold: Duration,
    ) -> Arc<Self> {
        let state = Arc::new(Mutex::new(WatcherState::new()));
        let shared = Arc::new(WatcherShared {
            brain_root,
            emit: Mutex::new(emit),
            poll_interval,
            stale_quiet_threshold: Mutex::new(stale_quiet_threshold),
            poll_mutex: Mutex::new(()),
            state: Arc::clone(&state),
            shutdown_notify: Arc::new(Notify::new()),
            poll_handle: Mutex::new(None),
        });
        Arc::new(Self {
            shared,
            #[cfg(test)]
            state,
        })
    }

    pub fn set_stale_quiet_threshold(&self, threshold: Duration) {
        *self
            .shared
            .stale_quiet_threshold
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = threshold;
    }

    pub fn attach_emitter(&self, emit: EventEmitter) {
        *self.shared.emit.lock().unwrap_or_else(|p| p.into_inner()) = emit;
    }

    pub fn register_subagent(&self, thread_id: &str, mut snapshot: SubagentSnapshot) {
        let (should_spawn, evicted) = {
            let mut guard = self.shared.state.lock().unwrap_or_else(|p| p.into_inner());
            if guard.shut_down {
                return;
            }
            let gen_id = guard.next_gen;
            guard.next_gen += 1;
            let key = subagent_key(thread_id, &snapshot.id);
            let completed_at_ms = (snapshot.status != SubagentStatus::Running)
                .then(|| snapshot.completed_at_ms.unwrap_or_else(now_epoch_ms));
            snapshot.completed_at_ms = completed_at_ms;
            remove_watcher_entry_locked(&mut guard, &self.shared.brain_root, &key);
            guard.entries.insert(
                key,
                TrackedEntry {
                    thread_id: thread_id.to_string(),
                    snapshot,
                    child_conversation_id: None,
                    generation: gen_id,
                    completed_at_ms,
                    order_seq: gen_id,
                    last_activity_at: SystemTime::now(),
                },
            );
            let evicted =
                enforce_thread_retention_locked(&mut guard, &self.shared.brain_root, thread_id);
            let should_spawn = if !guard.polling_active && guard.has_running() {
                guard.polling_active = true;
                true
            } else {
                false
            };
            (should_spawn, evicted)
        };

        self.shared.emit_removed(evicted);
        if should_spawn {
            self.shared.spawn_poller();
        }
    }

    /// Associates a child conversationId directly if the ACP `invoke_subagent` tool output contains it.
    pub fn ingest_tool_output(&self, thread_id: &str, subagent_id: &str, output: &str) {
        let Some(discovered) = extract_created_subagent(output) else {
            return;
        };
        let key = subagent_key(thread_id, subagent_id);
        let poll_target = {
            let mut guard = self.shared.state.lock().unwrap_or_else(|p| p.into_inner());
            if guard.shut_down || !guard.entries.contains_key(&key) {
                return;
            }
            let cid = discovered.conversation_id;
            guard.seen_child_ids.insert(cid.clone());
            guard.child_to_subagent.insert(cid.clone(), key.clone());
            let Some(c_path) = child_transcript_path(&self.shared.brain_root, &cid) else {
                return;
            };
            let prev_offset = guard
                .child_cursors
                .get(&c_path)
                .map(|c| c.offset)
                .unwrap_or(0);
            let already_rich = guard.emitted_rich_logs.contains(&key);
            let is_initial = if let Some(entry) = guard.entries.get_mut(&key) {
                let first_link =
                    entry.child_conversation_id.as_deref() != Some(cid.as_str()) || !already_rich;
                entry.child_conversation_id = Some(cid.clone());
                entry.last_activity_at = SystemTime::now();
                first_link
            } else {
                false
            };
            Some((key, cid, prev_offset, is_initial))
        };
        if let Some((sub_key, cid, prev_offset, is_initial)) = poll_target {
            if tokio::runtime::Handle::try_current()
                .is_ok_and(|h| h.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread)
            {
                tokio::task::block_in_place(|| {
                    self.shared
                        .poll_linked_child(&sub_key, &cid, prev_offset, is_initial);
                });
            } else {
                self.shared
                    .poll_linked_child(&sub_key, &cid, prev_offset, is_initial);
            }
        }
    }

    pub fn update_activity_if_unlinked(&self, thread_id: &str, subagent_id: &str, activity: &str) {
        let key = subagent_key(thread_id, subagent_id);
        let updated = {
            let mut guard = self.shared.state.lock().unwrap_or_else(|p| p.into_inner());
            let next_seq = guard.next_gen;
            let Some(entry) = guard.entries.get_mut(&key) else {
                return;
            };
            if entry.child_conversation_id.is_some()
                || entry.snapshot.status != SubagentStatus::Running
            {
                return;
            }
            if entry.snapshot.activity.as_deref() == Some(activity) {
                return;
            }
            entry.snapshot.activity = Some(activity.to_string());
            entry.last_activity_at = SystemTime::now();
            entry.order_seq = next_seq;
            let snap = entry.snapshot.clone();
            guard.next_gen = next_seq + 1;
            snap
        };
        self.shared.emit_event(EngineStreamEvent::SubagentUpdated {
            thread_id: thread_id.to_string(),
            subagent: updated,
        });
    }

    pub fn is_confirmed_running(&self, thread_id: &str, subagent_id: &str) -> bool {
        let threshold = *self
            .shared
            .stale_quiet_threshold
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let key = subagent_key(thread_id, subagent_id);
        let (child_id, last_activity_at) = {
            let guard = self.shared.state.lock().unwrap_or_else(|p| p.into_inner());
            let Some(entry) = guard.entries.get(&key) else {
                return false;
            };
            if entry.snapshot.status != SubagentStatus::Running {
                return false;
            }
            let Some(ref child_id) = entry.child_conversation_id else {
                return false;
            };
            (child_id.clone(), entry.last_activity_at)
        };
        let Some(transcript_path) = child_transcript_path(&self.shared.brain_root, &child_id)
        else {
            return false;
        };
        let mem_fresh = last_activity_at.elapsed().unwrap_or(Duration::ZERO) < threshold;
        let check_disk = || {
            let Ok(meta) = std::fs::metadata(&transcript_path) else {
                return false;
            };
            if mem_fresh {
                return true;
            }
            meta.modified()
                .ok()
                .is_some_and(|mt| mt.elapsed().unwrap_or(Duration::ZERO) < threshold)
        };
        if tokio::runtime::Handle::try_current()
            .is_ok_and(|h| h.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread)
        {
            tokio::task::block_in_place(check_disk)
        } else {
            check_disk()
        }
    }

    pub fn mark_terminal(
        &self,
        thread_id: &str,
        subagent_id: &str,
        status: SubagentStatus,
        activity: Option<String>,
    ) {
        let key = subagent_key(thread_id, subagent_id);
        let (updated_snap, evicted) = {
            let mut guard = self.shared.state.lock().unwrap_or_else(|p| p.into_inner());
            let next_seq = guard.next_gen;
            let Some(entry) = guard.entries.get_mut(&key) else {
                return;
            };
            if entry.snapshot.status != SubagentStatus::Running && entry.snapshot.status == status {
                return;
            }
            entry.snapshot.status = status;
            if let Some(act) = activity {
                entry.snapshot.activity = Some(act);
            } else {
                entry.snapshot.activity = Some(match status {
                    SubagentStatus::Completed => "done".to_string(),
                    SubagentStatus::Failed => "failed".to_string(),
                    SubagentStatus::Running => "running".to_string(),
                });
            }
            let completed_ms = (status != SubagentStatus::Running).then(now_epoch_ms);
            entry.completed_at_ms = completed_ms;
            entry.snapshot.completed_at_ms = completed_ms;
            entry.order_seq = next_seq;
            entry.last_activity_at = SystemTime::now();
            let snap = entry.snapshot.clone();
            guard.next_gen = next_seq + 1;
            let evicted =
                enforce_thread_retention_locked(&mut guard, &self.shared.brain_root, thread_id);
            (snap, evicted)
        };
        self.shared.emit_event(EngineStreamEvent::SubagentUpdated {
            thread_id: thread_id.to_string(),
            subagent: updated_snap,
        });
        self.shared.emit_removed(evicted);
    }

    pub fn list_subagents(&self, thread_id: &str) -> Vec<SubagentSnapshot> {
        let guard = self.shared.state.lock().unwrap_or_else(|p| p.into_inner());
        let mut items: Vec<&TrackedEntry> = guard
            .entries
            .values()
            .filter(|e| e.thread_id == thread_id)
            .collect();
        items.sort_by_key(|e| {
            retention_sort_key(
                e.snapshot.status,
                e.snapshot.started_at_ms,
                e.completed_at_ms,
                e.order_seq,
            )
        });
        items
            .into_iter()
            .take(MAX_SUBAGENTS_PER_THREAD)
            .map(|e| e.snapshot.clone())
            .collect()
    }

    pub fn list_all_subagents(&self) -> HashMap<String, Vec<SubagentSnapshot>> {
        let guard = self.shared.state.lock().unwrap_or_else(|p| p.into_inner());
        let mut by_thread: HashMap<String, Vec<&TrackedEntry>> = HashMap::new();
        for entry in guard.entries.values() {
            by_thread
                .entry(entry.thread_id.clone())
                .or_default()
                .push(entry);
        }
        by_thread
            .into_iter()
            .map(|(tid, mut items)| {
                items.sort_by_key(|e| {
                    retention_sort_key(
                        e.snapshot.status,
                        e.snapshot.started_at_ms,
                        e.completed_at_ms,
                        e.order_seq,
                    )
                });
                let snaps = items
                    .into_iter()
                    .take(MAX_SUBAGENTS_PER_THREAD)
                    .map(|e| e.snapshot.clone())
                    .collect();
                (tid, snaps)
            })
            .collect()
    }

    pub fn reconcile_parent_idle(
        &self,
        thread_id: &str,
        force_cancel: bool,
    ) -> Vec<SubagentSnapshot> {
        let threshold = if force_cancel {
            Duration::ZERO
        } else {
            *self
                .shared
                .stale_quiet_threshold
                .lock()
                .unwrap_or_else(|p| p.into_inner())
        };
        let candidates: Vec<(String, Option<String>, u64, SystemTime)> = {
            let guard = self.shared.state.lock().unwrap_or_else(|p| p.into_inner());
            if guard.shut_down {
                return Vec::new();
            }
            guard
                .entries
                .iter()
                .filter(|(_, e)| {
                    e.thread_id == thread_id && e.snapshot.status == SubagentStatus::Running
                })
                .map(|(k, e)| {
                    (
                        k.clone(),
                        e.child_conversation_id.clone(),
                        e.generation,
                        e.last_activity_at,
                    )
                })
                .collect()
        };
        if candidates.is_empty() {
            return Vec::new();
        }

        let now = SystemTime::now();
        let mut stale_keys = Vec::new();
        if force_cancel {
            for (key, _, gen_id, _) in candidates {
                stale_keys.push((key, gen_id));
            }
        } else {
            let check_candidates = || {
                let mut stale = Vec::new();
                for (key, cid_opt, gen_id, last_activity_at) in candidates {
                    let elapsed_mem = now
                        .duration_since(last_activity_at)
                        .unwrap_or(Duration::ZERO);
                    let last_update = if elapsed_mem >= threshold {
                        if let Some(cid) = cid_opt.as_deref() {
                            if let Some(c_path) =
                                child_transcript_path(&self.shared.brain_root, cid)
                            {
                                std::fs::metadata(&c_path)
                                    .and_then(|m| m.modified())
                                    .unwrap_or(last_activity_at)
                            } else {
                                last_activity_at
                            }
                        } else {
                            last_activity_at
                        }
                    } else {
                        last_activity_at
                    };
                    let elapsed = now.duration_since(last_update).unwrap_or(Duration::ZERO);
                    if elapsed >= threshold {
                        stale.push((key, gen_id));
                    }
                }
                stale
            };
            stale_keys = if tokio::runtime::Handle::try_current()
                .is_ok_and(|h| h.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread)
            {
                tokio::task::block_in_place(check_candidates)
            } else {
                check_candidates()
            };
        }
        if stale_keys.is_empty() {
            return Vec::new();
        }

        let activity = if force_cancel {
            "cancelled".to_string()
        } else {
            "stale · parent idle".to_string()
        };
        let mut guard = self.shared.state.lock().unwrap_or_else(|p| p.into_inner());
        let mut updated = Vec::new();
        for (key, expected_gen) in stale_keys {
            let next_seq = guard.next_gen;
            if let Some(entry) = guard.entries.get_mut(&key).filter(|e| {
                e.generation == expected_gen
                    && e.snapshot.status == SubagentStatus::Running
                    && now
                        .duration_since(e.last_activity_at)
                        .unwrap_or(Duration::ZERO)
                        >= threshold
            }) {
                let completed_ms = now_epoch_ms();
                entry.snapshot.status = SubagentStatus::Failed;
                entry.snapshot.activity = Some(activity.clone());
                entry.completed_at_ms = Some(completed_ms);
                entry.snapshot.completed_at_ms = Some(completed_ms);
                entry.order_seq = next_seq;
                entry.last_activity_at = now;
                updated.push(entry.snapshot.clone());
                guard.next_gen = next_seq + 1;
            }
        }
        let evicted = if updated.is_empty() {
            Vec::new()
        } else {
            enforce_thread_retention_locked(&mut guard, &self.shared.brain_root, thread_id)
        };
        drop(guard);
        self.shared.emit_removed(evicted);
        updated
    }

    pub fn prune_terminal_subagents(&self, thread_id: &str) -> Vec<String> {
        let mut guard = self.shared.state.lock().unwrap_or_else(|p| p.into_inner());
        prune_watcher_terminal_locked(&mut guard, &self.shared.brain_root, thread_id)
    }

    pub fn evict_expired_terminal_subagents(
        &self,
        done_ttl: Duration,
        stale_ttl: Duration,
    ) -> Vec<(String, String)> {
        let mut guard = self.shared.state.lock().unwrap_or_else(|p| p.into_inner());
        evict_watcher_expired_locked(&mut guard, &self.shared.brain_root, done_ttl, stale_ttl)
    }

    pub fn dismiss_subagent(&self, thread_id: &str, subagent_id: &str) -> bool {
        let key = subagent_key(thread_id, subagent_id);
        let mut guard = self.shared.state.lock().unwrap_or_else(|p| p.into_inner());
        dismiss_watcher_subagent_locked(&mut guard, &self.shared.brain_root, &key)
    }

    pub fn dismiss_terminal_subagents(&self, thread_id: &str) -> Vec<String> {
        self.prune_terminal_subagents(thread_id)
    }

    pub async fn subagent_transcript(
        &self,
        thread_id: &str,
        subagent_id: &str,
    ) -> Option<SubagentTranscriptSnapshot> {
        let shared = Arc::clone(&self.shared);
        let thread_id = thread_id.to_string();
        let subagent_id = subagent_id.to_string();
        tokio::task::spawn_blocking(move || {
            let _poll_guard = shared.poll_mutex.lock().unwrap_or_else(|p| p.into_inner());
            let (snapshot, child_cid, seq) = {
                let key = subagent_key(&thread_id, &subagent_id);
                let guard = shared.state.lock().unwrap_or_else(|p| p.into_inner());
                let entry = guard.entries.get(&key)?;
                let seq = guard.transcript_seqs.get(&key).copied().unwrap_or(0);
                let mut snap = entry.snapshot.clone();
                snap.completed_at_ms = snap.completed_at_ms.or(entry.completed_at_ms);
                (snap, entry.child_conversation_id.clone(), seq)
            };
            let mut snap = transcript::read_subagent_transcript_blocking(
                &shared.brain_root,
                &thread_id,
                &snapshot,
                child_cid.as_deref(),
            );
            snap.seq = seq;
            Some(snap)
        })
        .await
        .ok()
        .flatten()
    }

    pub fn bind_thread_session(&self, thread_id: &str, session_id: &str, cwd: Option<&str>) {
        if thread_id.trim().is_empty() || session_id.trim().is_empty() {
            return;
        }
        let mut guard = self.shared.state.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(prev_sid) = guard
            .thread_to_session
            .insert(thread_id.to_string(), session_id.to_string())
        {
            if prev_sid != session_id
                && guard.session_to_thread.get(&prev_sid).map(String::as_str) == Some(thread_id)
            {
                guard.session_to_thread.remove(&prev_sid);
            }
        }
        guard
            .session_to_thread
            .insert(session_id.to_string(), thread_id.to_string());
        if let Some(dir) = cwd.map(str::trim).filter(|s| !s.is_empty()) {
            guard
                .cwd_to_threads
                .entry(dir.to_string())
                .or_default()
                .insert(thread_id.to_string());
        }
    }

    pub fn subagent_status(&self, thread_id: &str, subagent_id: &str) -> Option<SubagentStatus> {
        let key = subagent_key(thread_id, subagent_id);
        let guard = self.shared.state.lock().unwrap_or_else(|p| p.into_inner());
        guard.entries.get(&key).map(|e| e.snapshot.status)
    }

    pub fn clear_thread_subagents(&self, thread_id: &str) {
        let removed = {
            let mut guard = self.shared.state.lock().unwrap_or_else(|p| p.into_inner());
            Self::remove_thread_entries_locked(&mut guard, &self.shared.brain_root, thread_id)
        };
        self.shared.emit_removed(removed);
    }

    pub fn clear_thread(&self, thread_id: &str) {
        let removed = {
            let mut guard = self.shared.state.lock().unwrap_or_else(|p| p.into_inner());
            let out =
                Self::remove_thread_entries_locked(&mut guard, &self.shared.brain_root, thread_id);
            if let Some(sid) = guard.thread_to_session.remove(thread_id) {
                if guard.session_to_thread.get(&sid).map(String::as_str) == Some(thread_id) {
                    guard.session_to_thread.remove(&sid);
                }
            }
            guard.cwd_to_threads.values_mut().for_each(|set| {
                set.remove(thread_id);
            });
            guard
                .parent_cursors
                .retain(|_, c| c.owner_thread_id.as_deref() != Some(thread_id));
            out
        };
        self.shared.emit_removed(removed);
    }

    fn remove_thread_entries_locked(
        guard: &mut WatcherState,
        brain_root: &Path,
        thread_id: &str,
    ) -> Vec<(String, String)> {
        let keys: Vec<String> = guard
            .entries
            .iter()
            .filter(|(_, e)| e.thread_id == thread_id)
            .map(|(k, _)| k.clone())
            .collect();
        let mut out = Vec::new();
        for k in keys {
            if let Some(pair) = remove_watcher_entry_locked(guard, brain_root, &k) {
                out.push(pair);
            }
        }
        out
    }

    pub fn shutdown(&self) {
        {
            let mut guard = self.shared.state.lock().unwrap_or_else(|p| p.into_inner());
            guard.shut_down = true;
            guard.polling_active = false;
            guard.entries.clear();
            guard.transcript_seqs.clear();
            guard.emitted_rich_logs.clear();
            guard.child_to_subagent.clear();
            guard.session_to_thread.clear();
            guard.thread_to_session.clear();
            guard.cwd_to_threads.clear();
        }
        self.shared.shutdown_notify.notify_waiters();
        if let Ok(mut handle_guard) = self.shared.poll_handle.lock() {
            if let Some(handle) = handle_guard.take() {
                handle.abort();
            }
        }
    }

    pub fn poll_once(&self) {
        if tokio::runtime::Handle::try_current()
            .is_ok_and(|h| h.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread)
        {
            tokio::task::block_in_place(|| self.shared.poll_once());
        } else {
            self.shared.poll_once();
        }
    }
}

#[async_trait::async_trait]
impl SubagentObserverPort for SubagentWatcher {
    fn attach_emitter(&self, emit: EventEmitter) {
        SubagentWatcher::attach_emitter(self, emit);
    }

    fn register_subagent(&self, thread_id: &str, snapshot: SubagentSnapshot) {
        SubagentWatcher::register_subagent(self, thread_id, snapshot);
    }

    fn ingest_tool_output(&self, thread_id: &str, subagent_id: &str, output: &str) {
        SubagentWatcher::ingest_tool_output(self, thread_id, subagent_id, output);
    }

    fn update_activity_if_unlinked(&self, thread_id: &str, subagent_id: &str, activity: &str) {
        SubagentWatcher::update_activity_if_unlinked(self, thread_id, subagent_id, activity);
    }

    fn is_confirmed_running(&self, thread_id: &str, subagent_id: &str) -> bool {
        SubagentWatcher::is_confirmed_running(self, thread_id, subagent_id)
    }

    fn mark_terminal(
        &self,
        thread_id: &str,
        subagent_id: &str,
        status: SubagentStatus,
        activity: Option<String>,
    ) {
        SubagentWatcher::mark_terminal(self, thread_id, subagent_id, status, activity);
    }

    fn clear_thread(&self, thread_id: &str) {
        SubagentWatcher::clear_thread(self, thread_id);
    }

    fn clear_thread_subagents(&self, thread_id: &str) {
        SubagentWatcher::clear_thread_subagents(self, thread_id);
    }

    fn bind_thread_session(&self, thread_id: &str, session_id: &str, cwd: Option<&str>) {
        SubagentWatcher::bind_thread_session(self, thread_id, session_id, cwd);
    }

    fn poll_now(&self) {
        SubagentWatcher::poll_once(self);
    }

    fn subagent_status(&self, thread_id: &str, subagent_id: &str) -> Option<SubagentStatus> {
        SubagentWatcher::subagent_status(self, thread_id, subagent_id)
    }

    fn list_subagents(&self, thread_id: &str) -> Vec<SubagentSnapshot> {
        SubagentWatcher::list_subagents(self, thread_id)
    }

    fn list_all_subagents(&self) -> HashMap<String, Vec<SubagentSnapshot>> {
        SubagentWatcher::list_all_subagents(self)
    }

    fn set_stale_quiet_threshold(&self, threshold: Duration) {
        SubagentWatcher::set_stale_quiet_threshold(self, threshold);
    }

    fn reconcile_parent_idle(&self, thread_id: &str, force_cancel: bool) -> Vec<SubagentSnapshot> {
        SubagentWatcher::reconcile_parent_idle(self, thread_id, force_cancel)
    }

    async fn subagent_transcript(
        &self,
        thread_id: &str,
        subagent_id: &str,
    ) -> Option<SubagentTranscriptSnapshot> {
        SubagentWatcher::subagent_transcript(self, thread_id, subagent_id).await
    }

    fn note_layer1_transcript_seq(&self, thread_id: &str, subagent_id: &str, seq: u64) {
        let key = subagent_key(thread_id, subagent_id);
        let mut guard = self.shared.state.lock().unwrap_or_else(|p| p.into_inner());
        let entry = guard.transcript_seqs.entry(key).or_insert(0);
        if seq > *entry {
            *entry = seq;
        }
    }

    fn has_linked_transcript(&self, thread_id: &str, subagent_id: &str) -> bool {
        let key = subagent_key(thread_id, subagent_id);
        let guard = self.shared.state.lock().unwrap_or_else(|p| p.into_inner());
        guard.emitted_rich_logs.contains(&key)
    }

    fn prune_terminal_subagents(&self, thread_id: &str) -> Vec<String> {
        SubagentWatcher::prune_terminal_subagents(self, thread_id)
    }

    fn evict_expired_terminal_subagents(
        &self,
        done_ttl: Duration,
        stale_ttl: Duration,
    ) -> Vec<(String, String)> {
        SubagentWatcher::evict_expired_terminal_subagents(self, done_ttl, stale_ttl)
    }

    fn dismiss_subagent(&self, thread_id: &str, subagent_id: &str) -> bool {
        SubagentWatcher::dismiss_subagent(self, thread_id, subagent_id)
    }

    fn dismiss_terminal_subagents(&self, thread_id: &str) -> Vec<String> {
        SubagentWatcher::dismiss_terminal_subagents(self, thread_id)
    }

    fn shutdown(&self) {
        SubagentWatcher::shutdown(self);
    }
}

impl Drop for SubagentWatcher {
    fn drop(&mut self) {
        self.shutdown();
    }
}
