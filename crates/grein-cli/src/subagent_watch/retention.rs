use std::cmp::Reverse;
use std::collections::HashMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use grein_core::port::dto::{
    SubagentSnapshot, SubagentStatus, SubagentTranscriptSnapshot,
};

use super::transcript::synthesize_transcript_snapshot;

pub const MAX_SUBAGENTS_PER_THREAD: usize = 50;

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

#[derive(Debug, Clone)]
struct RetainedEntry {
    snapshot: SubagentSnapshot,
    completed_at_ms: Option<u64>,
    order_seq: u64,
    last_activity_at: SystemTime,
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
        let completed_at = (snapshot.status != SubagentStatus::Running).then(now_epoch_ms);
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
        } else {
            list.push(RetainedEntry {
                snapshot,
                completed_at_ms: completed_at,
                order_seq: seq,
                last_activity_at: now,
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
            let elapsed = now
                .duration_since(entry.last_activity_at)
                .unwrap_or(Duration::ZERO);
            if elapsed >= threshold {
                self.next_seq += 1;
                entry.snapshot.status = SubagentStatus::Failed;
                entry.snapshot.activity = Some(activity.clone());
                entry.completed_at_ms = Some(now_epoch_ms());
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

    pub(crate) fn synthesize_transcript(
        &self,
        thread_id: &str,
        subagent_id: &str,
    ) -> Option<SubagentTranscriptSnapshot> {
        self.by_thread
            .get(thread_id)?
            .iter()
            .find(|e| e.snapshot.id == subagent_id)
            .map(|e| synthesize_transcript_snapshot(thread_id, &e.snapshot))
    }
}
