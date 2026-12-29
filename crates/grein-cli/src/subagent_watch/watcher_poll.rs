use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use grein_core::port::dto::{
    EngineStreamEvent, SubagentSnapshot, SubagentStatus, SubagentTranscriptEntry,
};
use serde_json::Value;
use tokio::sync::Notify;

use super::parser::{
    child_conflicts_with_owner, child_transcript_path, detect_child_terminal_state,
    extract_child_activity, extract_transcript_correlation, find_matching_unlinked_key_for_thread,
    parse_parent_transcript_lines, read_child_deltas, read_complete_lines_from,
    resolve_parent_owner_thread, scan_brain_dir_candidates, ChildTranscriptDelta,
    DiscoveredSubagent, ParentTranscriptDelta, MAX_BRAIN_DIR_ENTRIES,
};
use super::retention::{
    is_terminal_expired, now_epoch_ms, retention_sort_key, MAX_SUBAGENTS_PER_THREAD,
};
use super::transcript::parse_transcript_value_into;
use super::{shorten_model_name, EventEmitter};

const RECENT_PARENT_WINDOW: Duration = Duration::from_secs(300);
const MAX_PENDING_DISCOVERIES: usize = 64;

#[derive(Debug, Clone)]
pub(super) struct TrackedEntry {
    pub(super) thread_id: String,
    pub(super) snapshot: SubagentSnapshot,
    pub(super) child_conversation_id: Option<String>,
    pub(super) generation: u64,
    pub(super) completed_at_ms: Option<u64>,
    pub(super) order_seq: u64,
    pub(super) last_activity_at: SystemTime,
}

#[derive(Debug, Default)]
pub(super) struct ParentCursor {
    pub(super) offset: u64,
    pub(super) owner_thread_id: Option<String>,
    pub(super) pending_invocations: Vec<(Option<String>, Option<String>)>,
    pub(super) pending_discoveries: Vec<DiscoveredSubagent>,
}

#[derive(Debug, Default)]
pub(super) struct ChildCursor {
    pub(super) offset: u64,
}

pub(super) struct WatcherState {
    pub(super) entries: HashMap<String, TrackedEntry>,
    pub(super) transcript_seqs: HashMap<String, u64>,
    pub(super) emitted_rich_logs: HashSet<String>,
    pub(super) child_to_subagent: HashMap<String, String>,
    pub(super) seen_child_ids: HashSet<String>,
    pub(super) session_to_thread: HashMap<String, String>,
    pub(super) thread_to_session: HashMap<String, String>,
    pub(super) cwd_to_threads: HashMap<String, HashSet<String>>,
    pub(super) parent_cursors: HashMap<PathBuf, ParentCursor>,
    pub(super) child_cursors: HashMap<PathBuf, ChildCursor>,
    pub(super) next_gen: u64,
    pub(super) polling_active: bool,
    pub(super) shut_down: bool,
    pub(super) created_at: SystemTime,
}

impl WatcherState {
    pub(super) fn new() -> Self {
        Self {
            entries: HashMap::new(),
            transcript_seqs: HashMap::new(),
            emitted_rich_logs: HashSet::new(),
            child_to_subagent: HashMap::new(),
            seen_child_ids: HashSet::new(),
            session_to_thread: HashMap::new(),
            thread_to_session: HashMap::new(),
            cwd_to_threads: HashMap::new(),
            parent_cursors: HashMap::new(),
            child_cursors: HashMap::new(),
            next_gen: 1,
            polling_active: false,
            shut_down: false,
            created_at: SystemTime::now(),
        }
    }

    pub(super) fn has_running(&self) -> bool {
        self.entries
            .values()
            .any(|e| e.snapshot.status == SubagentStatus::Running)
    }
}

pub(super) struct WatcherShared {
    pub(super) brain_root: PathBuf,
    pub(super) emit: Mutex<EventEmitter>,
    pub(super) poll_interval: Duration,
    pub(super) stale_quiet_threshold: Mutex<Duration>,
    pub(super) poll_mutex: Mutex<()>,
    pub(super) state: Arc<Mutex<WatcherState>>,
    pub(super) shutdown_notify: Arc<Notify>,
    pub(super) poll_handle: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl WatcherShared {
    pub(super) fn emit_event(&self, event: EngineStreamEvent) {
        let emitter = self.emit.lock().unwrap_or_else(|p| p.into_inner()).clone();
        (emitter)(event);
    }

    pub(super) fn emit_removed(&self, removed: Vec<(String, String)>) {
        for (thread_id, subagent_id) in removed {
            self.emit_event(EngineStreamEvent::SubagentRemoved {
                thread_id,
                subagent_id,
            });
        }
    }

    pub(super) fn spawn_poller(self: &Arc<Self>) {
        if tokio::runtime::Handle::try_current().is_err() {
            let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
            guard.polling_active = false;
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

    pub(super) fn poll_once(self: &Arc<Self>) {
        let _poll_guard = self.poll_mutex.lock().unwrap_or_else(|p| p.into_inner());
        let (created_at, skip_conv_ids, parent_offsets, linked_children, bound_sessions) = {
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
                            e.child_conversation_id.as_ref().and_then(|cid| {
                                let c_path = child_transcript_path(&self.brain_root, cid)?;
                                let prev = guard
                                    .child_cursors
                                    .get(&c_path)
                                    .map(|c| c.offset)
                                    .unwrap_or(0);
                                Some((k.clone(), cid.clone(), prev))
                            })
                        })
                        .flatten()
                })
                .collect();
            let bound_sessions: Vec<String> = guard.thread_to_session.values().cloned().collect();
            (
                guard.created_at,
                skip,
                parent_offsets,
                linked_children,
                bound_sessions,
            )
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

        let mut candidate_transcripts =
            scan_brain_dir_candidates(&self.brain_root, cutoff, MAX_BRAIN_DIR_ENTRIES);
        for sid in bound_sessions {
            if !candidate_transcripts.iter().any(|(cid, _)| cid == &sid) {
                if let Some(t_path) = child_transcript_path(&self.brain_root, &sid) {
                    if t_path.is_file() {
                        candidate_transcripts.push((sid, t_path));
                    }
                }
            }
        }

        let mut parent_deltas = Vec::new();
        for (conv_id, t_path) in candidate_transcripts {
            if skip_conv_ids.contains(&conv_id) {
                continue;
            }
            let prev_offset = parent_offsets.get(&t_path).copied().unwrap_or(0);
            let (new_offset, lines) = read_complete_lines_from(&t_path, prev_offset);
            if lines.is_empty()
                && new_offset == prev_offset
                && !parent_offsets.contains_key(&t_path)
            {
                continue;
            }
            let parsed = parse_parent_transcript_lines(
                &self.brain_root,
                &t_path,
                &lines,
                stale_child_cutoff,
            );
            parent_deltas.push(ParentTranscriptDelta {
                conv_id,
                path: t_path,
                new_offset,
                correlation: parsed.correlation,
                invocations: parsed.invocations,
                discoveries: parsed.discoveries,
                senders: parsed.senders,
            });
        }

        let mut child_deltas = read_child_deltas(&self.brain_root, &linked_children);

        let mut events_to_emit: Vec<EngineStreamEvent> = Vec::new();
        let mut newly_linked: Vec<(String, String, u64)> = Vec::new();
        let mut discovered_senders: Vec<(Option<String>, String)> = Vec::new();

        {
            let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
            if guard.shut_down {
                return;
            }
            let running_threads: HashSet<String> = guard
                .entries
                .values()
                .filter(|e| e.snapshot.status == SubagentStatus::Running)
                .map(|e| e.thread_id.clone())
                .collect();
            let has_unbound_running = running_threads
                .iter()
                .any(|t| !guard.thread_to_session.contains_key(t));

            for delta in parent_deltas {
                let mut cursor = guard.parent_cursors.remove(&delta.path).unwrap_or_default();
                let owner_tid = resolve_parent_owner_thread(
                    &delta.conv_id,
                    cursor.owner_thread_id.as_deref(),
                    &delta.correlation,
                    &guard.session_to_thread,
                    &guard.thread_to_session,
                    &guard.cwd_to_threads,
                    &running_threads,
                );
                if owner_tid.is_some() {
                    cursor.owner_thread_id = owner_tid.clone();
                }
                if owner_tid.is_none() && !has_unbound_running {
                    // Preserve unread discoveries when no running subagent is registered yet
                    // so a registration race does not permanently skip child linkage.
                    if delta.discoveries.is_empty() && delta.senders.is_empty() {
                        if delta.new_offset > cursor.offset {
                            cursor.offset = delta.new_offset;
                        }
                        guard.parent_cursors.insert(delta.path, cursor);
                    } else if cursor.offset > 0 || cursor.owner_thread_id.is_some() {
                        guard.parent_cursors.insert(delta.path, cursor);
                    }
                    continue;
                }
                if delta.new_offset > cursor.offset {
                    cursor.offset = delta.new_offset;
                }
                cursor.pending_invocations.extend(delta.invocations);

                for (mut discovered, child_is_stale) in delta.discoveries {
                    if !child_is_stale
                        && !guard.seen_child_ids.contains(&discovered.conversation_id)
                        && !cursor
                            .pending_discoveries
                            .iter()
                            .any(|d| d.conversation_id == discovered.conversation_id)
                    {
                        if discovered.role.is_none() || discovered.agent_type.is_none() {
                            if let Some((p_role, p_type)) = (!cursor.pending_invocations.is_empty())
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
                        if cursor.pending_discoveries.len() >= MAX_PENDING_DISCOVERIES {
                            cursor.pending_discoveries.remove(0);
                        }
                        cursor.pending_discoveries.push(discovered);
                    }
                }

                let mut remaining_discoveries =
                    Vec::with_capacity(cursor.pending_discoveries.len());
                for discovered in cursor.pending_discoveries.drain(..) {
                    if guard.seen_child_ids.contains(&discovered.conversation_id) {
                        continue;
                    }
                    let cid = discovered.conversation_id.clone();
                    if let Some(matched_key) = find_matching_unlinked_key_for_thread(
                        &guard.entries,
                        owner_tid.as_deref(),
                        discovered.role.as_deref(),
                        discovered.agent_type.as_deref(),
                        Some(&guard.thread_to_session),
                    ) {
                        guard.seen_child_ids.insert(cid.clone());
                        guard
                            .child_to_subagent
                            .insert(cid.clone(), matched_key.clone());
                        if let Some(entry) = guard.entries.get_mut(&matched_key) {
                            entry.child_conversation_id = Some(cid.clone());
                            if cursor.owner_thread_id.is_none() {
                                cursor.owner_thread_id = Some(entry.thread_id.clone());
                            }
                        }
                        let prev = child_transcript_path(&self.brain_root, &cid)
                            .and_then(|c_path| guard.child_cursors.get(&c_path).map(|c| c.offset))
                            .unwrap_or(0);
                        newly_linked.push((matched_key, cid, prev));
                    } else {
                        remaining_discoveries.push(discovered);
                    }
                }
                cursor.pending_discoveries = remaining_discoveries;

                for sender in delta.senders {
                    discovered_senders.push((owner_tid.clone(), sender));
                }
                guard.parent_cursors.insert(delta.path, cursor);
            }

            if newly_linked.is_empty() {
                apply_child_deltas(
                    &mut guard,
                    &self.brain_root,
                    std::mem::take(&mut child_deltas),
                    &HashSet::new(),
                    &mut events_to_emit,
                );
                apply_discovered_senders(
                    &mut guard,
                    &self.brain_root,
                    &discovered_senders,
                    &mut events_to_emit,
                );
            }
        }

        if !newly_linked.is_empty() {
            let newly_linked_keys: HashSet<String> =
                newly_linked.iter().map(|(k, _, _)| k.clone()).collect();
            let new_child_deltas = read_child_deltas(&self.brain_root, &newly_linked);
            child_deltas.extend(new_child_deltas);
            let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
            if guard.shut_down {
                return;
            }
            apply_child_deltas(
                &mut guard,
                &self.brain_root,
                child_deltas,
                &newly_linked_keys,
                &mut events_to_emit,
            );
            apply_discovered_senders(
                &mut guard,
                &self.brain_root,
                &discovered_senders,
                &mut events_to_emit,
            );
        }

        for ev in events_to_emit {
            self.emit_event(ev);
        }
    }

    pub(super) fn poll_linked_child(
        self: &Arc<Self>,
        sub_key: &str,
        cid: &str,
        prev_offset: u64,
        is_initial: bool,
    ) {
        let _poll_guard = self.poll_mutex.lock().unwrap_or_else(|p| p.into_inner());
        let effective_offset = {
            let guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
            if guard.shut_down {
                return;
            }
            let Some(c_path) = child_transcript_path(&self.brain_root, cid) else {
                return;
            };
            guard
                .child_cursors
                .get(&c_path)
                .map(|c| c.offset)
                .unwrap_or(prev_offset)
        };
        let linked = vec![(sub_key.to_string(), cid.to_string(), effective_offset)];
        let child_deltas = read_child_deltas(&self.brain_root, &linked);
        let newly_linked_keys = if is_initial {
            HashSet::from([sub_key.to_string()])
        } else {
            HashSet::new()
        };
        let mut events_to_emit = Vec::new();
        {
            let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
            if guard.shut_down {
                return;
            }
            apply_child_deltas(
                &mut guard,
                &self.brain_root,
                child_deltas,
                &newly_linked_keys,
                &mut events_to_emit,
            );
        }
        for ev in events_to_emit {
            self.emit_event(ev);
        }
    }
}

pub(super) fn remove_watcher_entry_locked(
    guard: &mut WatcherState,
    brain_root: &Path,
    key: &str,
) -> Option<(String, String)> {
    guard.transcript_seqs.remove(key);
    guard.emitted_rich_logs.remove(key);
    let entry = guard.entries.remove(key)?;
    if let Some(cid) = entry.child_conversation_id {
        guard.child_to_subagent.remove(&cid);
        if let Some(c_path) = child_transcript_path(brain_root, &cid) {
            guard.child_cursors.remove(&c_path);
        }
    }
    Some((entry.thread_id, entry.snapshot.id))
}

pub(super) fn enforce_thread_retention_locked(
    guard: &mut WatcherState,
    brain_root: &Path,
    thread_id: &str,
) -> Vec<(String, String)> {
    let mut ranked: Vec<(String, _)> = guard
        .entries
        .iter()
        .filter(|(_, e)| e.thread_id == thread_id)
        .map(|(k, e)| {
            (
                k.clone(),
                retention_sort_key(
                    e.snapshot.status,
                    e.snapshot.started_at_ms,
                    e.completed_at_ms,
                    e.order_seq,
                ),
            )
        })
        .collect();
    if ranked.len() <= MAX_SUBAGENTS_PER_THREAD {
        return Vec::new();
    }
    ranked.sort_by_key(|(_, rank)| *rank);
    let mut evicted = Vec::new();
    for (key, _) in ranked.into_iter().skip(MAX_SUBAGENTS_PER_THREAD) {
        if let Some(pair) = remove_watcher_entry_locked(guard, brain_root, &key) {
            evicted.push(pair);
        }
    }
    evicted
}

pub(super) fn prune_watcher_terminal_locked(
    guard: &mut WatcherState,
    brain_root: &Path,
    thread_id: &str,
) -> Vec<String> {
    let keys: Vec<String> = guard
        .entries
        .iter()
        .filter(|(_, e)| e.thread_id == thread_id && e.snapshot.status != SubagentStatus::Running)
        .map(|(k, _)| k.clone())
        .collect();
    let mut removed = Vec::with_capacity(keys.len());
    for key in keys {
        if let Some((_, subagent_id)) = remove_watcher_entry_locked(guard, brain_root, &key) {
            removed.push(subagent_id);
        }
    }
    removed
}

pub(super) fn evict_watcher_expired_locked(
    guard: &mut WatcherState,
    brain_root: &Path,
    done_ttl: Duration,
    stale_ttl: Duration,
) -> Vec<(String, String)> {
    let now_ms = now_epoch_ms();
    let keys: Vec<String> = guard
        .entries
        .iter()
        .filter(|(_, e)| {
            is_terminal_expired(&e.snapshot, e.completed_at_ms, now_ms, done_ttl, stale_ttl)
        })
        .map(|(k, _)| k.clone())
        .collect();
    let mut removed = Vec::with_capacity(keys.len());
    for key in keys {
        if let Some(pair) = remove_watcher_entry_locked(guard, brain_root, &key) {
            removed.push(pair);
        }
    }
    removed
}

pub(super) fn dismiss_watcher_subagent_locked(
    guard: &mut WatcherState,
    brain_root: &Path,
    key: &str,
) -> bool {
    let Some(entry) = guard.entries.get(key) else {
        return false;
    };
    if entry.snapshot.status == SubagentStatus::Running {
        return false;
    }
    remove_watcher_entry_locked(guard, brain_root, key).is_some()
}

fn apply_child_deltas(
    guard: &mut WatcherState,
    brain_root: &Path,
    deltas: Vec<ChildTranscriptDelta>,
    newly_linked_keys: &HashSet<String>,
    events_to_emit: &mut Vec<EngineStreamEvent>,
) {
    let mut handled_linked = HashSet::new();
    for delta in deltas {
        guard
            .child_cursors
            .entry(delta.child_path)
            .or_default()
            .offset = delta.new_offset;

        let is_initial_link = newly_linked_keys.contains(&delta.sub_key);
        if delta.lines.is_empty() && !is_initial_link {
            continue;
        }
        let vals: Vec<Value> = delta
            .lines
            .iter()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .collect();
        let conflict = guard.entries.get(&delta.sub_key).is_some_and(|e| {
            let bound_sid = guard
                .thread_to_session
                .get(&e.thread_id)
                .map(String::as_str);
            child_conflicts_with_owner(
                &extract_transcript_correlation(&vals),
                &e.thread_id,
                bound_sid,
            )
        });
        if conflict {
            continue;
        }
        let seq_bump = guard.next_gen;
        let Some(entry) = guard.entries.get_mut(&delta.sub_key) else {
            continue;
        };
        let mut still_running = entry.snapshot.status == SubagentStatus::Running;
        if !still_running && !is_initial_link {
            continue;
        }
        if is_initial_link {
            handled_linked.insert(delta.sub_key.clone());
        }
        let mut changed = false;
        let now = SystemTime::now();
        entry.last_activity_at = now;

        let mut parsed_entries: Vec<SubagentTranscriptEntry> = Vec::new();
        for val in &vals {
            parse_transcript_value_into(val, &mut parsed_entries);
            if !still_running {
                continue;
            }
            if let Some(raw_model) = val.get("model").and_then(Value::as_str) {
                let short = shorten_model_name(raw_model);
                if !short.is_empty() && entry.snapshot.model.as_deref() != Some(&short) {
                    entry.snapshot.model = Some(short);
                    changed = true;
                }
            }
            if let Some(act) = extract_child_activity(val) {
                if entry.snapshot.activity.as_deref() != Some(&act) {
                    entry.snapshot.activity = Some(act);
                    changed = true;
                }
            }
            if let Some((term_status, term_act)) = detect_child_terminal_state(val) {
                let completed_ms = now_epoch_ms();
                entry.snapshot.status = term_status;
                entry.snapshot.activity = Some(term_act);
                entry.completed_at_ms = Some(completed_ms);
                entry.snapshot.completed_at_ms = Some(completed_ms);
                entry.order_seq = seq_bump;
                changed = true;
                still_running = false;
            }
        }

        let tid = entry.thread_id.clone();
        let subagent_id = entry.snapshot.id.clone();
        let snap = entry.snapshot.clone();
        let emit_transcript = !parsed_entries.is_empty() || is_initial_link;
        let has_rich_log = !parsed_entries.is_empty();

        if changed {
            if snap.status != SubagentStatus::Running {
                guard.next_gen = seq_bump + 1;
                for (etid, esid) in enforce_thread_retention_locked(guard, brain_root, &tid) {
                    events_to_emit.push(EngineStreamEvent::SubagentRemoved {
                        thread_id: etid,
                        subagent_id: esid,
                    });
                }
            }
            events_to_emit.push(EngineStreamEvent::SubagentUpdated {
                thread_id: tid.clone(),
                subagent: snap,
            });
        }

        if emit_transcript {
            let is_first_rich_emit =
                has_rich_log && guard.emitted_rich_logs.insert(delta.sub_key.clone());
            let next_tseq = {
                let seq_slot = guard.transcript_seqs.entry(delta.sub_key).or_insert(0);
                *seq_slot += 1;
                *seq_slot
            };
            events_to_emit.push(EngineStreamEvent::SubagentTranscriptUpdated {
                thread_id: tid,
                subagent_id,
                seq: next_tseq,
                entries: parsed_entries,
                replace: is_first_rich_emit,
                has_rich_log,
            });
        }
    }

    for sub_key in newly_linked_keys {
        if handled_linked.contains(sub_key) {
            continue;
        }
        let Some((tid, subagent_id)) = guard
            .entries
            .get(sub_key)
            .map(|e| (e.thread_id.clone(), e.snapshot.id.clone()))
        else {
            continue;
        };
        let next_tseq = {
            let seq_slot = guard.transcript_seqs.entry(sub_key.clone()).or_insert(0);
            *seq_slot += 1;
            *seq_slot
        };
        events_to_emit.push(EngineStreamEvent::SubagentTranscriptUpdated {
            thread_id: tid,
            subagent_id,
            seq: next_tseq,
            entries: Vec::new(),
            replace: false,
            has_rich_log: false,
        });
    }
}

fn apply_discovered_senders(
    guard: &mut WatcherState,
    brain_root: &Path,
    discovered_senders: &[(Option<String>, String)],
    events_to_emit: &mut Vec<EngineStreamEvent>,
) {
    for (owner_tid, sender_id) in discovered_senders {
        if let Some(sub_key) = guard.child_to_subagent.get(sender_id).cloned() {
            let next_seq = guard.next_gen;
            let transitioned = if let Some(entry) = guard.entries.get_mut(&sub_key) {
                if owner_tid.as_deref().is_some_and(|t| t != entry.thread_id) {
                    None
                } else if entry.snapshot.status == SubagentStatus::Running {
                    let completed_ms = now_epoch_ms();
                    entry.snapshot.status = SubagentStatus::Completed;
                    entry.snapshot.activity = Some("done".to_string());
                    entry.completed_at_ms = Some(completed_ms);
                    entry.snapshot.completed_at_ms = Some(completed_ms);
                    entry.order_seq = next_seq;
                    entry.last_activity_at = SystemTime::now();
                    Some((entry.thread_id.clone(), entry.snapshot.clone()))
                } else {
                    None
                }
            } else {
                None
            };
            if let Some((tid, snap)) = transitioned {
                guard.next_gen = next_seq + 1;
                events_to_emit.push(EngineStreamEvent::SubagentUpdated {
                    thread_id: tid.clone(),
                    subagent: snap,
                });
                for (etid, esid) in enforce_thread_retention_locked(guard, brain_root, &tid) {
                    events_to_emit.push(EngineStreamEvent::SubagentRemoved {
                        thread_id: etid,
                        subagent_id: esid,
                    });
                }
            }
        }
    }
}
