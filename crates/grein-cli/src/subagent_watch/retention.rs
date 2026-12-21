use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use grein_core::port::dto::{
    SubagentSnapshot, SubagentStatus, SubagentTranscriptEntry, SubagentTranscriptEntryKind,
    SubagentTranscriptSnapshot,
};

use super::transcript::{cap_entry_detail_chars, synthesize_transcript_snapshot};

pub const MAX_SUBAGENTS_PER_THREAD: usize = 50;
pub const DEFAULT_DONE_RETENTION_TTL: Duration = Duration::from_secs(300);
pub const DEFAULT_STALE_RETENTION_TTL: Duration = Duration::from_secs(60);
pub(crate) const MAX_LAYER1_TRANSCRIPT_ENTRIES: usize = 500;
pub(crate) const MAX_LAYER1_ENTRY_CHARS: usize = 4_000;

pub fn is_stale_failed_snapshot(snapshot: &SubagentSnapshot) -> bool {
    snapshot.status == SubagentStatus::Failed
        && snapshot
            .activity
            .as_deref()
            .is_some_and(|a| a.starts_with("stale"))
}

pub fn is_terminal_expired(
    snapshot: &SubagentSnapshot,
    completed_at_ms: Option<u64>,
    now_ms: u64,
    done_ttl: Duration,
    stale_ttl: Duration,
) -> bool {
    if snapshot.status == SubagentStatus::Running {
        return false;
    }
    let Some(reference_ms) = completed_at_ms.or(snapshot.completed_at_ms) else {
        return false;
    };
    let ttl = if is_stale_failed_snapshot(snapshot) {
        stale_ttl
    } else {
        done_ttl
    };
    u128::from(now_ms.saturating_sub(reference_ms)) >= ttl.as_millis()
}

pub(crate) fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

pub(crate) fn retention_sort_key(
    status: SubagentStatus,
    started_at_ms: u64,
    completed_at_ms: Option<u64>,
    order_seq: u64,
) -> (u8, Reverse<u64>, Reverse<u64>) {
    match status {
        SubagentStatus::Running => (0, Reverse(started_at_ms), Reverse(order_seq)),
        SubagentStatus::Completed | SubagentStatus::Failed => (
            1,
            Reverse(completed_at_ms.unwrap_or(started_at_ms)),
            Reverse(order_seq),
        ),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Layer1TranscriptUpdate {
    pub(crate) seq: u64,
    pub(crate) entries: Vec<SubagentTranscriptEntry>,
    pub(crate) replace: bool,
    pub(crate) has_rich_log: bool,
}

#[derive(Debug, Clone)]
struct RetainedEntry {
    snapshot: SubagentSnapshot,
    completed_at_ms: Option<u64>,
    order_seq: u64,
    last_activity_at: SystemTime,
    entries: Vec<SubagentTranscriptEntry>,
    truncated: bool,
    transcript_seq: u64,
    has_rich_log: bool,
}

#[derive(Default)]
pub(crate) struct Layer1SubagentStore {
    by_thread: HashMap<String, Vec<RetainedEntry>>,
    next_seq: u64,
}

impl Layer1SubagentStore {
    pub(crate) fn upsert(
        &mut self,
        thread_id: &str,
        snapshot: SubagentSnapshot,
    ) -> Vec<String> {
        self.next_seq += 1;
        let seq = self.next_seq;
        let now = SystemTime::now();
        let completed_at = (snapshot.status != SubagentStatus::Running)
            .then(|| snapshot.completed_at_ms.unwrap_or_else(now_epoch_ms));
        let list = self.by_thread.entry(thread_id.to_string()).or_default();

        if let Some(existing) = list.iter_mut().find(|e| e.snapshot.id == snapshot.id) {
            let was_running = existing.snapshot.status == SubagentStatus::Running;
            let is_terminal = snapshot.status != SubagentStatus::Running;
            existing.snapshot = snapshot;
            existing.order_seq = seq;
            existing.last_activity_at = now;
            if is_terminal && (was_running || existing.completed_at_ms.is_none()) {
                existing.completed_at_ms = completed_at;
            } else if !is_terminal {
                existing.completed_at_ms = None;
            }
            existing.snapshot.completed_at_ms = existing.completed_at_ms;
        } else {
            let mut snapshot = snapshot;
            snapshot.completed_at_ms = completed_at;
            list.push(RetainedEntry {
                snapshot,
                completed_at_ms: completed_at,
                order_seq: seq,
                last_activity_at: now,
                entries: Vec::new(),
                truncated: false,
                transcript_seq: 0,
                has_rich_log: false,
            });
        }

        list.sort_by_key(|e| {
            retention_sort_key(
                e.snapshot.status,
                e.snapshot.started_at_ms,
                e.completed_at_ms,
                e.order_seq,
            )
        });
        if list.len() > MAX_SUBAGENTS_PER_THREAD {
            list.drain(MAX_SUBAGENTS_PER_THREAD..)
                .map(|e| e.snapshot.id)
                .collect()
        } else {
            Vec::new()
        }
    }

    pub(crate) fn clear_thread(&mut self, thread_id: &str) -> Vec<String> {
        self.by_thread
            .remove(thread_id)
            .map(|entries| entries.into_iter().map(|e| e.snapshot.id).collect())
            .unwrap_or_default()
    }

    pub(crate) fn subagent_status(
        &self,
        thread_id: &str,
        subagent_id: &str,
    ) -> Option<SubagentStatus> {
        self.by_thread
            .get(thread_id)
            .and_then(|list| list.iter().find(|e| e.snapshot.id == subagent_id))
            .map(|e| e.snapshot.status)
    }

    pub(crate) fn reconcile_parent_idle(
        &mut self,
        thread_id: &str,
        force_cancel: bool,
        quiet_threshold: Duration,
    ) -> Vec<SubagentSnapshot> {
        self.reconcile_parent_idle_excluding(
            thread_id,
            force_cancel,
            quiet_threshold,
            &HashSet::new(),
        )
    }

    pub fn reconcile_parent_idle_excluding(
        &mut self,
        thread_id: &str,
        force_cancel: bool,
        quiet_threshold: Duration,
        excluded_ids: &HashSet<String>,
    ) -> Vec<SubagentSnapshot> {
        let Some(list) = self.by_thread.get_mut(thread_id) else {
            return Vec::new();
        };
        let threshold = if force_cancel {
            Duration::ZERO
        } else {
            quiet_threshold
        };
        let now = SystemTime::now();
        let activity = if force_cancel {
            "cancelled".to_string()
        } else {
            "stale · parent idle".to_string()
        };
        let mut updated = Vec::new();
        for entry in list.iter_mut() {
            if entry.snapshot.status != SubagentStatus::Running {
                continue;
            }
            if !force_cancel && excluded_ids.contains(&entry.snapshot.id) {
                continue;
            }
            let elapsed = now
                .duration_since(entry.last_activity_at)
                .unwrap_or(Duration::ZERO);
            if elapsed >= threshold {
                self.next_seq += 1;
                entry.snapshot.status = SubagentStatus::Failed;
                entry.snapshot.activity = Some(activity.clone());
                entry.completed_at_ms = Some(now_epoch_ms());
                entry.snapshot.completed_at_ms = entry.completed_at_ms;
                entry.order_seq = self.next_seq;
                updated.push(entry.snapshot.clone());
            }
        }
        list.sort_by_key(|e| {
            retention_sort_key(
                e.snapshot.status,
                e.snapshot.started_at_ms,
                e.completed_at_ms,
                e.order_seq,
            )
        });
        updated
    }

    pub(crate) fn list_all(&self) -> HashMap<String, Vec<SubagentSnapshot>> {
        self.by_thread
            .iter()
            .filter(|(_, v)| !v.is_empty())
            .map(|(tid, entries)| {
                let mut sorted = entries.clone();
                sorted.sort_by_key(|e| {
                    retention_sort_key(
                        e.snapshot.status,
                        e.snapshot.started_at_ms,
                        e.completed_at_ms,
                        e.order_seq,
                    )
                });
                (
                    tid.clone(),
                    sorted.into_iter().map(|e| e.snapshot).collect(),
                )
            })
            .collect()
    }

    fn push_entry_on(
        entry: &mut RetainedEntry,
        mut item: SubagentTranscriptEntry,
    ) -> Layer1TranscriptUpdate {
        item.detail = item
            .detail
            .map(|d| cap_entry_detail_chars(&d, MAX_LAYER1_ENTRY_CHARS));
        entry.has_rich_log = true;
        entry.transcript_seq += 1;
        entry.last_activity_at = SystemTime::now();
        entry.entries.push(item.clone());

        let mut replace = false;
        if entry.entries.len() > MAX_LAYER1_TRANSCRIPT_ENTRIES {
            let drop_count = entry.entries.len() - MAX_LAYER1_TRANSCRIPT_ENTRIES;
            entry.entries.drain(..drop_count);
            entry.truncated = true;
            replace = true;
        }

        Layer1TranscriptUpdate {
            seq: entry.transcript_seq,
            entries: if replace {
                entry.entries.clone()
            } else {
                vec![item]
            },
            replace,
            has_rich_log: true,
        }
    }

    pub(crate) fn record_initial_prompt(
        &mut self,
        thread_id: &str,
        subagent_id: &str,
        prompt: &str,
        timestamp_ms: Option<u64>,
    ) -> Option<Layer1TranscriptUpdate> {
        let trimmed = prompt.trim();
        if trimmed.is_empty() {
            return None;
        }
        let entry = self
            .by_thread
            .get_mut(thread_id)?
            .iter_mut()
            .find(|e| e.snapshot.id == subagent_id)?;
        if entry.entries.first().is_some_and(|e| {
            e.kind == SubagentTranscriptEntryKind::Status && e.title == "Prompt"
        }) {
            return None;
        }
        let item = SubagentTranscriptEntry {
            kind: SubagentTranscriptEntryKind::Status,
            title: "Prompt".to_string(),
            detail: Some(cap_entry_detail_chars(trimmed, MAX_LAYER1_ENTRY_CHARS)),
            timestamp_ms,
        };
        Some(Self::push_entry_on(entry, item))
    }

    pub(crate) fn append_entry(
        &mut self,
        thread_id: &str,
        subagent_id: &str,
        item: SubagentTranscriptEntry,
    ) -> Option<Layer1TranscriptUpdate> {
        let entry = self
            .by_thread
            .get_mut(thread_id)?
            .iter_mut()
            .find(|e| e.snapshot.id == subagent_id)?;
        Some(Self::push_entry_on(entry, item))
    }

    pub(crate) fn append_text_delta(
        &mut self,
        thread_id: &str,
        subagent_id: &str,
        kind: SubagentTranscriptEntryKind,
        title: &str,
        delta: &str,
        timestamp_ms: Option<u64>,
    ) -> Option<Layer1TranscriptUpdate> {
        if delta.is_empty() {
            return None;
        }
        if !matches!(
            kind,
            SubagentTranscriptEntryKind::Message | SubagentTranscriptEntryKind::Thought
        ) {
            return self.append_entry(
                thread_id,
                subagent_id,
                SubagentTranscriptEntry {
                    kind,
                    title: title.to_string(),
                    detail: Some(delta.to_string()),
                    timestamp_ms,
                },
            );
        }

        let entry = self
            .by_thread
            .get_mut(thread_id)?
            .iter_mut()
            .find(|e| e.snapshot.id == subagent_id)?;

        let delta_chars = delta.chars().count();
        if let Some(last) = entry
            .entries
            .last_mut()
            .filter(|last| last.kind == kind && last.title == title)
        {
            let cur_chars = last.detail.as_deref().map_or(0, |d| d.chars().count());
            if cur_chars < MAX_LAYER1_ENTRY_CHARS
                && cur_chars.saturating_add(delta_chars) <= MAX_LAYER1_ENTRY_CHARS
            {
                let detail = last.detail.get_or_insert_with(String::new);
                detail.push_str(delta);
                if timestamp_ms.is_some() {
                    last.timestamp_ms = timestamp_ms;
                }
                entry.has_rich_log = true;
                entry.transcript_seq += 1;
                entry.last_activity_at = SystemTime::now();
                return Some(Layer1TranscriptUpdate {
                    seq: entry.transcript_seq,
                    entries: vec![SubagentTranscriptEntry {
                        kind,
                        title: title.to_string(),
                        detail: Some(delta.to_string()),
                        timestamp_ms,
                    }],
                    replace: false,
                    has_rich_log: true,
                });
            }
        }

        if delta.trim().is_empty() {
            return None;
        }
        let item = SubagentTranscriptEntry {
            kind,
            title: title.to_string(),
            detail: Some(cap_entry_detail_chars(delta, MAX_LAYER1_ENTRY_CHARS)),
            timestamp_ms,
        };
        Some(Self::push_entry_on(entry, item))
    }

    pub(crate) fn synthesize_transcript(
        &self,
        thread_id: &str,
        subagent_id: &str,
    ) -> Option<SubagentTranscriptSnapshot> {
        self.by_thread
            .get(thread_id)?
            .iter()
            .find(|e| e.snapshot.id == subagent_id)
            .map(|e| {
                let completed_at_ms = e.completed_at_ms.or(e.snapshot.completed_at_ms);
                if e.has_rich_log {
                    SubagentTranscriptSnapshot {
                        thread_id: thread_id.to_string(),
                        subagent_id: e.snapshot.id.clone(),
                        role: e.snapshot.role.clone(),
                        agent_type: e.snapshot.agent_type.clone(),
                        model: e.snapshot.model.clone(),
                        status: e.snapshot.status,
                        started_at_ms: e.snapshot.started_at_ms,
                        completed_at_ms,
                        activity: e.snapshot.activity.clone(),
                        has_rich_log: true,
                        seq: e.transcript_seq,
                        entries: e.entries.clone(),
                        truncated: e.truncated,
                    }
                } else {
                    let mut snap = synthesize_transcript_snapshot(thread_id, &e.snapshot);
                    snap.completed_at_ms = completed_at_ms;
                    snap.seq = e.transcript_seq;
                    snap
                }
            })
    }

    pub fn prune_terminal_subagents(&mut self, thread_id: &str) -> Vec<String> {
        let Some(list) = self.by_thread.get_mut(thread_id) else {
            return Vec::new();
        };
        let mut removed = Vec::new();
        let mut kept = Vec::with_capacity(list.len());
        for entry in list.drain(..) {
            if entry.snapshot.status == SubagentStatus::Running {
                kept.push(entry);
            } else {
                removed.push(entry.snapshot.id);
            }
        }
        *list = kept;
        if list.is_empty() {
            self.by_thread.remove(thread_id);
        }
        removed
    }

    pub fn evict_expired_terminal_subagents(
        &mut self,
        done_ttl: Duration,
        stale_ttl: Duration,
    ) -> Vec<(String, String)> {
        let now_ms = now_epoch_ms();
        let mut removed = Vec::new();
        for (thread_id, list) in &mut self.by_thread {
            let mut kept = Vec::with_capacity(list.len());
            for entry in list.drain(..) {
                if is_terminal_expired(
                    &entry.snapshot,
                    entry.completed_at_ms,
                    now_ms,
                    done_ttl,
                    stale_ttl,
                ) {
                    removed.push((thread_id.clone(), entry.snapshot.id));
                } else {
                    kept.push(entry);
                }
            }
            *list = kept;
        }
        self.by_thread.retain(|_, list| !list.is_empty());
        removed
    }

    pub fn dismiss_subagent(&mut self, thread_id: &str, subagent_id: &str) -> bool {
        let Some(list) = self.by_thread.get_mut(thread_id) else {
            return false;
        };
        let Some(pos) = list.iter().position(|e| e.snapshot.id == subagent_id) else {
            return false;
        };
        if list[pos].snapshot.status == SubagentStatus::Running {
            return false;
        }
        list.remove(pos);
        if list.is_empty() {
            self.by_thread.remove(thread_id);
        }
        true
    }

    pub fn sync_terminal_from_observer(
        &mut self,
        thread_id: &str,
        snapshot: &SubagentSnapshot,
    ) {
        if snapshot.status == SubagentStatus::Running {
            return;
        }
        let Some(list) = self.by_thread.get_mut(thread_id) else {
            return;
        };
        let Some(entry) = list.iter_mut().find(|e| e.snapshot.id == snapshot.id) else {
            return;
        };
        let completed_at = snapshot
            .completed_at_ms
            .or(entry.completed_at_ms)
            .unwrap_or_else(now_epoch_ms);
        entry.snapshot.status = snapshot.status;
        entry.snapshot.activity = snapshot.activity.clone();
        entry.completed_at_ms = Some(completed_at);
        entry.snapshot.completed_at_ms = Some(completed_at);
        self.next_seq += 1;
        entry.order_seq = self.next_seq;
        list.sort_by_key(|e| {
            retention_sort_key(
                e.snapshot.status,
                e.snapshot.started_at_ms,
                e.completed_at_ms,
                e.order_seq,
            )
        });
    }
}
