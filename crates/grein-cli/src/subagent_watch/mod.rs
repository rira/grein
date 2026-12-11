use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use grein_core::port::dto::{EngineStreamEvent, SubagentSnapshot, SubagentStatus};
use serde_json::Value;
use tokio::sync::Notify;

mod parser;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_hardening;

pub use parser::{extract_created_subagent, shorten_model_name, DiscoveredSubagent};

use parser::{
    child_transcript_path, detect_child_terminal_state, extract_child_activity,
    extract_message_senders, find_matching_unlinked_key, has_truncated_fields,
    index_truncated_steps, read_complete_lines_from, subagent_key,
};

const DEFAULT_POLL_INTERVAL: Duration = Duration::from_millis(500);
const DEFAULT_REMOVAL_DELAY: Duration = Duration::from_millis(2500);
const RECENT_PARENT_WINDOW: Duration = Duration::from_secs(300);
pub(super) const MAX_BRAIN_DIR_ENTRIES: usize = 512;

struct ParentTranscriptDelta {
    path: PathBuf,
    new_offset: u64,
    invocations: Vec<(Option<String>, Option<String>)>,
    discoveries: Vec<(DiscoveredSubagent, bool)>,
    senders: Vec<String>,
}

struct ChildTranscriptDelta {
    sub_key: String,
    child_path: PathBuf,
    new_offset: u64,
    lines: Vec<String>,
}

pub(super) fn scan_brain_dir_candidates(
    brain_root: &Path,
    cutoff: SystemTime,
    max_entries: usize,
) -> Vec<(String, PathBuf)> {
    let Ok(dir_entries) = fs::read_dir(brain_root) else {
        return Vec::new();
    };
    let max_inspected = max_entries.saturating_mul(8).max(max_entries);
    let mut candidates = Vec::new();
    for (inspected, entry) in dir_entries.flatten().enumerate() {
        if inspected >= max_inspected || candidates.len() >= max_entries {
            break;
        }
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(conv_id) = path.file_name().and_then(|n| n.to_str()).map(str::to_string) else {
            continue;
        };
        let t_path = child_transcript_path(brain_root, &conv_id);
        let Ok(meta) = fs::metadata(&t_path) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let modified_recent = meta.modified().map(|mt| mt >= cutoff).unwrap_or(true);
        if modified_recent {
            candidates.push((conv_id, t_path));
        }
    }
    candidates
}

pub type EventEmitter = Arc<dyn Fn(EngineStreamEvent) + Send + Sync>;

/// Outbound port for observing subagent lifecycles spawned by an agent turn.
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

#[derive(Debug, Clone)]
pub(super) struct TrackedEntry {
    pub(super) thread_id: String,
    pub(super) snapshot: SubagentSnapshot,
    pub(super) child_conversation_id: Option<String>,
    pub(super) generation: u64,
}

#[derive(Debug, Default)]
struct ParentCursor {
    offset: u64,
    pending_invocations: Vec<(Option<String>, Option<String>)>,
}

#[derive(Debug, Default)]
struct ChildCursor {
    offset: u64,
}

pub(super) struct WatcherState {
    entries: HashMap<String, TrackedEntry>,
    child_to_subagent: HashMap<String, String>,
    seen_child_ids: HashSet<String>,
    parent_cursors: HashMap<PathBuf, ParentCursor>,
    child_cursors: HashMap<PathBuf, ChildCursor>,
    next_gen: u64,
    pub(super) polling_active: bool,
    shut_down: bool,
    created_at: SystemTime,
}

impl WatcherState {
    fn new() -> Self {
        Self {
            entries: HashMap::new(),
            child_to_subagent: HashMap::new(),
            seen_child_ids: HashSet::new(),
            parent_cursors: HashMap::new(),
            child_cursors: HashMap::new(),
            next_gen: 1,
            polling_active: false,
            shut_down: false,
            created_at: SystemTime::now(),
        }
    }

    fn has_running(&self) -> bool {
        self.entries
            .values()
            .any(|e| e.snapshot.status == SubagentStatus::Running)
    }
}

struct WatcherShared {
    brain_root: PathBuf,
    emit: Mutex<EventEmitter>,
    poll_interval: Duration,
    removal_delay: Duration,
    state: Arc<Mutex<WatcherState>>,
    shutdown_notify: Arc<Notify>,
    poll_handle: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl WatcherShared {
    fn emit_event(&self, event: EngineStreamEvent) {
        let emitter = self
            .emit
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        (emitter)(event);
    }

    fn schedule_removal(
        self: &Arc<Self>,
        thread_id: String,
        subagent_id: String,
        expected_gen: u64,
    ) {
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let shared = Arc::clone(self);
        let delay = self.removal_delay;
        tokio::spawn(async move {
            tokio::select! {
                _ = tokio::time::sleep(delay) => {}
                _ = shared.shutdown_notify.notified() => {
                    return;
                }
            }
            let should_emit = {
                let mut guard = shared.state.lock().unwrap_or_else(|p| p.into_inner());
                if guard.shut_down {
                    return;
                }
                let key = subagent_key(&thread_id, &subagent_id);
                let matches = guard.entries.get(&key).is_some_and(|e| {
                    e.generation == expected_gen && e.snapshot.status != SubagentStatus::Running
                });
                if matches {
                    if let Some(entry) = guard.entries.remove(&key) {
                        if let Some(cid) = entry.child_conversation_id {
                            guard.child_to_subagent.remove(&cid);
                        }
                    }
                    true
                } else {
                    false
                }
            };
            if should_emit {
                shared.emit_event(EngineStreamEvent::SubagentRemoved {
                    thread_id,
                    subagent_id,
                });
            }
        });
    }

    fn spawn_poller(self: &Arc<Self>) {
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let shared = Arc::clone(self);
        let handle = tokio::spawn(async move {
            loop {
                let w = Arc::clone(&shared);
                let _ = tokio::task::spawn_blocking(move || {
                    w.poll_once();
                })
                .await;

                let should_stop = {
                    let mut guard = shared.state.lock().unwrap_or_else(|p| p.into_inner());
                    if guard.shut_down || !guard.has_running() {
                        guard.polling_active = false;
                        true
                    } else {
                        false
                    }
                };
                if should_stop {
                    break;
                }

                tokio::select! {
                    _ = tokio::time::sleep(shared.poll_interval) => {}
                    _ = shared.shutdown_notify.notified() => {
                        let mut guard = shared.state.lock().unwrap_or_else(|p| p.into_inner());
                        guard.polling_active = false;
                        break;
                    }
                }
            }
        });
        if let Ok(mut handle_guard) = self.poll_handle.lock() {
            *handle_guard = Some(handle);
        }
    }

    fn poll_once(self: &Arc<Self>) {
        let (created_at, skip_conv_ids, parent_offsets, linked_children) = {
            let guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
            if guard.shut_down || !guard.has_running() {
                return;
            }
            let mut skip: HashSet<String> = guard.child_to_subagent.keys().cloned().collect();
            skip.extend(guard.seen_child_ids.iter().cloned());
            let parent_offsets: HashMap<PathBuf, u64> = guard
                .parent_cursors
                .iter()
                .map(|(p, c)| (p.clone(), c.offset))
                .collect();
            let linked_children: Vec<(String, String, u64)> = guard
                .entries
                .iter()
                .filter_map(|(k, e)| {
                    (e.snapshot.status == SubagentStatus::Running)
                        .then(|| {
                            e.child_conversation_id.as_ref().map(|cid| {
                                let c_path = child_transcript_path(&self.brain_root, cid);
                                let prev = guard
                                    .child_cursors
                                    .get(&c_path)
                                    .map(|c| c.offset)
                                    .unwrap_or(0);
                                (k.clone(), cid.clone(), prev)
                            })
                        })
                        .flatten()
                })
                .collect();
            (guard.created_at, skip, parent_offsets, linked_children)
        };

        if !self.brain_root.is_dir() {
            return;
        }

        let cutoff = created_at
            .checked_sub(RECENT_PARENT_WINDOW)
            .unwrap_or(SystemTime::UNIX_EPOCH);
        let stale_child_cutoff = created_at
            .checked_sub(Duration::from_secs(30))
            .unwrap_or(SystemTime::UNIX_EPOCH);

        let candidate_transcripts =
            scan_brain_dir_candidates(&self.brain_root, cutoff, MAX_BRAIN_DIR_ENTRIES);

        let mut parent_deltas = Vec::new();
        for (conv_id, t_path) in candidate_transcripts {
            if skip_conv_ids.contains(&conv_id) {
                continue;
            }
            let prev_offset = parent_offsets.get(&t_path).copied().unwrap_or(0);
            let (new_offset, lines) = read_complete_lines_from(&t_path, prev_offset);
            if lines.is_empty() && new_offset == prev_offset && !parent_offsets.contains_key(&t_path)
            {
                continue;
            }
            let parsed_vals: Vec<Value> = lines
                .iter()
                .filter_map(|line| serde_json::from_str::<Value>(line).ok())
                .collect();
            let needed_steps: HashSet<u64> = parsed_vals
                .iter()
                .filter(|val| has_truncated_fields(val))
                .filter_map(|val| val.get("step_index").and_then(Value::as_u64))
                .collect();
            let resolved_steps = index_truncated_steps(&t_path, &needed_steps);

            let mut invocations = Vec::new();
            let mut discoveries = Vec::new();
            let mut senders = Vec::new();

            for val in &parsed_vals {
                let item = val
                    .get("step_index")
                    .and_then(Value::as_u64)
                    .filter(|_| has_truncated_fields(val))
                    .and_then(|idx| resolved_steps.get(&idx))
                    .unwrap_or(val);

                if let Some(calls) = item.get("tool_calls").and_then(Value::as_array) {
                    for tc in calls {
                        let tc_name = tc.get("name").and_then(Value::as_str).unwrap_or("");
                        if tc_name.contains("invoke_subagent") {
                            let args = tc.get("args");
                            let role = args
                                .and_then(|a| a.get("Role").or_else(|| a.get("role")))
                                .and_then(Value::as_str)
                                .map(|s| s.trim_matches('"').trim().to_string())
                                .filter(|s| !s.is_empty());
                            let ty = args
                                .and_then(|a| a.get("TypeName").or_else(|| a.get("typeName")))
                                .and_then(Value::as_str)
                                .map(|s| s.trim_matches('"').trim().to_string())
                                .filter(|s| !s.is_empty());
                            invocations.push((role, ty));
                        }
                    }
                }

                if let Some(content) = item.get("content").and_then(Value::as_str) {
                    if let Some(discovered) = extract_created_subagent(content) {
                        let child_dir = self.brain_root.join(&discovered.conversation_id);
                        let child_is_stale = fs::metadata(&child_dir)
                            .and_then(|m| m.modified())
                            .map(|mt| mt < stale_child_cutoff)
                            .unwrap_or(false);
                        discoveries.push((discovered, child_is_stale));
                    }
                    senders.extend(extract_message_senders(content));
                }
            }

            parent_deltas.push(ParentTranscriptDelta {
                path: t_path,
                new_offset,
                invocations,
                discoveries,
                senders,
            });
        }

        let mut child_deltas = read_child_deltas(&self.brain_root, &linked_children);

        let mut events_to_emit: Vec<EngineStreamEvent> = Vec::new();
        let mut removals_to_schedule: Vec<(String, String, u64)> = Vec::new();
        let mut newly_linked: Vec<(String, String, u64)> = Vec::new();
        let mut discovered_senders: Vec<String> = Vec::new();

        {
            let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
            if guard.shut_down {
                return;
            }

            for delta in parent_deltas {
                let mut cursor = guard.parent_cursors.remove(&delta.path).unwrap_or_default();
                if delta.new_offset > cursor.offset {
                    cursor.offset = delta.new_offset;
                }
                cursor.pending_invocations.extend(delta.invocations);

                for (mut discovered, child_is_stale) in delta.discoveries {
                    if !child_is_stale
                        && !guard.seen_child_ids.contains(&discovered.conversation_id)
                    {
                        if discovered.role.is_none() || discovered.agent_type.is_none() {
                            if let Some((p_role, p_type)) =
                                (!cursor.pending_invocations.is_empty())
                                    .then(|| cursor.pending_invocations.remove(0))
                            {
                                if discovered.role.is_none() {
                                    discovered.role = p_role;
                                }
                                if discovered.agent_type.is_none() {
                                    discovered.agent_type = p_type;
                                }
                            }
                        }
                        let cid = discovered.conversation_id.clone();
                        if let Some(matched_key) = find_matching_unlinked_key(
                            &guard.entries,
                            discovered.role.as_deref(),
                            discovered.agent_type.as_deref(),
                        ) {
                            guard.seen_child_ids.insert(cid.clone());
                            guard.child_to_subagent.insert(cid.clone(), matched_key.clone());
                            if let Some(entry) = guard.entries.get_mut(&matched_key) {
                                entry.child_conversation_id = Some(cid.clone());
                            }
                            let c_path = child_transcript_path(&self.brain_root, &cid);
                            let prev = guard
                                .child_cursors
                                .get(&c_path)
                                .map(|c| c.offset)
                                .unwrap_or(0);
                            newly_linked.push((matched_key, cid, prev));
                        }
                    }
                }

                discovered_senders.extend(delta.senders);
                guard.parent_cursors.insert(delta.path, cursor);
            }

            if newly_linked.is_empty() {
                apply_child_deltas(
                    &mut guard,
                    std::mem::take(&mut child_deltas),
                    &mut events_to_emit,
                    &mut removals_to_schedule,
                );
                apply_discovered_senders(
                    &mut guard,
                    &discovered_senders,
                    &mut events_to_emit,
                    &mut removals_to_schedule,
                );
            }
        }

        if !newly_linked.is_empty() {
            let new_child_deltas = read_child_deltas(&self.brain_root, &newly_linked);
            let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
            if guard.shut_down {
                return;
            }
            apply_child_deltas(
                &mut guard,
                child_deltas,
                &mut events_to_emit,
                &mut removals_to_schedule,
            );
            apply_child_deltas(
                &mut guard,
                new_child_deltas,
                &mut events_to_emit,
                &mut removals_to_schedule,
            );
            apply_discovered_senders(
                &mut guard,
                &discovered_senders,
                &mut events_to_emit,
                &mut removals_to_schedule,
            );
        }

        for ev in events_to_emit {
            self.emit_event(ev);
        }
        for (tid, sid, gen_id) in removals_to_schedule {
            self.schedule_removal(tid, sid, gen_id);
        }
    }
}

fn read_child_deltas(
    brain_root: &Path,
    linked: &[(String, String, u64)],
) -> Vec<ChildTranscriptDelta> {
    let mut deltas = Vec::new();
    for (sub_key, child_id, prev_offset) in linked {
        let child_path = child_transcript_path(brain_root, child_id);
        if !child_path.is_file() {
            continue;
        }
        let (new_offset, lines) = read_complete_lines_from(&child_path, *prev_offset);
        if new_offset != *prev_offset || !lines.is_empty() {
            deltas.push(ChildTranscriptDelta {
                sub_key: sub_key.clone(),
                child_path,
                new_offset,
                lines,
            });
        }
    }
    deltas
}

fn apply_child_deltas(
    guard: &mut WatcherState,
    deltas: Vec<ChildTranscriptDelta>,
    events_to_emit: &mut Vec<EngineStreamEvent>,
    removals_to_schedule: &mut Vec<(String, String, u64)>,
) {
    for delta in deltas {
        guard
            .child_cursors
            .entry(delta.child_path)
            .or_default()
            .offset = delta.new_offset;

        if delta.lines.is_empty() {
            continue;
        }
        let Some(entry) = guard.entries.get_mut(&delta.sub_key) else {
            continue;
        };
        if entry.snapshot.status != SubagentStatus::Running {
            continue;
        }
        let mut changed = false;

        for line in delta.lines {
            let Ok(val) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if let Some(raw_model) = val.get("model").and_then(Value::as_str) {
                let short = shorten_model_name(raw_model);
                if !short.is_empty() && entry.snapshot.model.as_deref() != Some(&short) {
                    entry.snapshot.model = Some(short);
                    changed = true;
                }
            }
            if let Some(act) = extract_child_activity(&val) {
                if entry.snapshot.activity.as_deref() != Some(&act) {
                    entry.snapshot.activity = Some(act);
                    changed = true;
                }
            }
            if let Some((term_status, term_act)) = detect_child_terminal_state(&val) {
                entry.snapshot.status = term_status;
                entry.snapshot.activity = Some(term_act);
                changed = true;
                removals_to_schedule.push((
                    entry.thread_id.clone(),
                    entry.snapshot.id.clone(),
                    entry.generation,
                ));
                break;
            }
        }

        if changed {
            events_to_emit.push(EngineStreamEvent::SubagentUpdated {
                thread_id: entry.thread_id.clone(),
                subagent: entry.snapshot.clone(),
            });
        }
    }
}

fn apply_discovered_senders(
    guard: &mut WatcherState,
    discovered_senders: &[String],
    events_to_emit: &mut Vec<EngineStreamEvent>,
    removals_to_schedule: &mut Vec<(String, String, u64)>,
) {
    for sender_id in discovered_senders {
        if let Some(sub_key) = guard.child_to_subagent.get(sender_id).cloned() {
            if let Some(entry) = guard.entries.get_mut(&sub_key) {
                if entry.snapshot.status == SubagentStatus::Running {
                    entry.snapshot.status = SubagentStatus::Completed;
                    entry.snapshot.activity = Some("done".to_string());
                    events_to_emit.push(EngineStreamEvent::SubagentUpdated {
                        thread_id: entry.thread_id.clone(),
                        subagent: entry.snapshot.clone(),
                    });
                    removals_to_schedule.push((
                        entry.thread_id.clone(),
                        entry.snapshot.id.clone(),
                        entry.generation,
                    ));
                }
            }
        }
    }
}

/// Read-only Layer-2 tailer over `~/.gemini/antigravity-cli/brain` transcripts.
pub struct SubagentWatcher {
    shared: Arc<WatcherShared>,
    #[cfg(test)]
    pub(super) state: Arc<Mutex<WatcherState>>,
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
            DEFAULT_REMOVAL_DELAY,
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
        Self::with_timings(brain_root, emit, DEFAULT_POLL_INTERVAL, DEFAULT_REMOVAL_DELAY)
    }

    pub fn with_timings(
        brain_root: PathBuf,
        emit: EventEmitter,
        poll_interval: Duration,
        removal_delay: Duration,
    ) -> Arc<Self> {
        let state = Arc::new(Mutex::new(WatcherState::new()));
        let shared = Arc::new(WatcherShared {
            brain_root,
            emit: Mutex::new(emit),
            poll_interval,
            removal_delay,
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

    pub fn attach_emitter(&self, emit: EventEmitter) {
        *self.shared.emit.lock().unwrap_or_else(|p| p.into_inner()) = emit;
    }

    pub fn register_subagent(&self, thread_id: &str, snapshot: SubagentSnapshot) {
        let should_spawn = {
            let mut guard = self.shared.state.lock().unwrap_or_else(|p| p.into_inner());
            if guard.shut_down {
                return;
            }
            let gen_id = guard.next_gen;
            guard.next_gen += 1;
            let key = subagent_key(thread_id, &snapshot.id);
            guard.entries.insert(
                key,
                TrackedEntry {
                    thread_id: thread_id.to_string(),
                    snapshot,
                    child_conversation_id: None,
                    generation: gen_id,
                },
            );
            if !guard.polling_active {
                guard.polling_active = true;
                true
            } else {
                false
            }
        };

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
        let mut guard = self.shared.state.lock().unwrap_or_else(|p| p.into_inner());
        if guard.entries.contains_key(&key) {
            let cid = discovered.conversation_id;
            guard.seen_child_ids.insert(cid.clone());
            guard.child_to_subagent.insert(cid.clone(), key.clone());
            if let Some(entry) = guard.entries.get_mut(&key) {
                entry.child_conversation_id = Some(cid);
            }
        }
    }

    pub fn update_activity_if_unlinked(&self, thread_id: &str, subagent_id: &str, activity: &str) {
        let key = subagent_key(thread_id, subagent_id);
        let updated = {
            let mut guard = self.shared.state.lock().unwrap_or_else(|p| p.into_inner());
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
            entry.snapshot.clone()
        };
        self.shared.emit_event(EngineStreamEvent::SubagentUpdated {
            thread_id: thread_id.to_string(),
            subagent: updated,
        });
    }

    pub fn is_confirmed_running(&self, thread_id: &str, subagent_id: &str) -> bool {
        let key = subagent_key(thread_id, subagent_id);
        let child_id = {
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
            child_id.clone()
        };
        let transcript_path = child_transcript_path(&self.shared.brain_root, &child_id);
        let exists_check = || transcript_path.exists();
        if tokio::runtime::Handle::try_current()
            .is_ok_and(|h| h.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread)
        {
            tokio::task::block_in_place(exists_check)
        } else {
            exists_check()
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
        let transition = {
            let mut guard = self.shared.state.lock().unwrap_or_else(|p| p.into_inner());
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
            (entry.snapshot.clone(), entry.generation)
        };
        self.shared.emit_event(EngineStreamEvent::SubagentUpdated {
            thread_id: thread_id.to_string(),
            subagent: transition.0,
        });
        self.shared
            .schedule_removal(thread_id.to_string(), subagent_id.to_string(), transition.1);
    }

    pub fn clear_thread(&self, thread_id: &str) {
        let removed: Vec<(String, String)> = {
            let mut guard = self.shared.state.lock().unwrap_or_else(|p| p.into_inner());
            let keys: Vec<String> = guard
                .entries
                .iter()
                .filter(|(_, e)| e.thread_id == thread_id)
                .map(|(k, _)| k.clone())
                .collect();
            let mut out = Vec::new();
            for k in keys {
                if let Some(entry) = guard.entries.remove(&k) {
                    if let Some(cid) = entry.child_conversation_id {
                        guard.child_to_subagent.remove(&cid);
                    }
                    out.push((entry.thread_id, entry.snapshot.id));
                }
            }
            out
        };
        for (tid, sid) in removed {
            self.shared.emit_event(EngineStreamEvent::SubagentRemoved {
                thread_id: tid,
                subagent_id: sid,
            });
        }
    }

    pub fn shutdown(&self) {
        {
            let mut guard = self.shared.state.lock().unwrap_or_else(|p| p.into_inner());
            guard.shut_down = true;
            guard.polling_active = false;
            guard.entries.clear();
            guard.child_to_subagent.clear();
        }
        self.shared.shutdown_notify.notify_waiters();
        if let Ok(mut handle_guard) = self.shared.poll_handle.lock() {
            if let Some(handle) = handle_guard.take() {
                handle.abort();
            }
        }
    }

    pub fn poll_once(&self) {
        self.shared.poll_once();
    }
}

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

    fn shutdown(&self) {
        SubagentWatcher::shutdown(self);
    }
}

impl Drop for SubagentWatcher {
    fn drop(&mut self) {
        self.shutdown();
    }
}
