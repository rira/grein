use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use grein_core::model::NodeId;
use grein_core::port::dto::{
    EngineStreamEvent, ImageAttachment, QueuedTurnSummary, RemovedQueuedTurn, ThreadQueueSnapshot,
};
use tokio::sync::watch;
use tokio::task::AbortHandle;

use super::super::types::EngineError;
use super::turn_queue_helpers::finish_drain_resume;
use super::EngineRuntime;

#[derive(Clone)]
pub(super) struct QueuedTurn {
    pub(super) queue_id: String,
    pub(super) prompt: String,
    pub(super) attachments: Vec<ImageAttachment>,
    pub(super) created_at_ms: u64,
    pub(super) steer: bool,
}

struct ThreadTurnQueueState {
    queue: VecDeque<QueuedTurn>,
    paused: bool,
    paused_before_steer: Option<bool>,
    delete_pause_count: usize,
    paused_before_delete: bool,
    active_queue_id: Option<String>,
    active_user_node_id: Option<String>,
    direct_active_count: usize,
    worker_running: bool,
    worker_gen: u64,
    worker_abort: Option<AbortHandle>,
    steer_cancel_count: usize,
    steer_watch: watch::Sender<bool>,
}

impl Default for ThreadTurnQueueState {
    fn default() -> Self {
        let (steer_watch, _) = watch::channel(false);
        Self {
            queue: VecDeque::new(),
            paused: false,
            paused_before_steer: None,
            delete_pause_count: 0,
            paused_before_delete: false,
            active_queue_id: None,
            active_user_node_id: None,
            direct_active_count: 0,
            worker_running: false,
            worker_gen: 0,
            worker_abort: None,
            steer_cancel_count: 0,
            steer_watch,
        }
    }
}

fn start_worker_locked(entry: &mut ThreadTurnQueueState) -> u64 {
    entry.worker_running = true;
    entry.worker_gen = entry.worker_gen.wrapping_add(1);
    entry.worker_gen
}

pub(super) enum EnqueuePlan {
    StartImmediately {
        item: QueuedTurn,
        worker_gen: u64,
    },
    Queued {
        event: EngineStreamEvent,
        spawn_drain: Option<u64>,
    },
}

pub(super) enum SteerPlan {
    StartImmediately {
        item: QueuedTurn,
        worker_gen: u64,
    },
    Queued {
        event: EngineStreamEvent,
        spawn_drain: Option<u64>,
        cancel_prev_paused: Option<bool>,
    },
}

#[must_use]
#[derive(Debug)]
pub(super) struct DrainResumePlan {
    pub(super) event: Option<EngineStreamEvent>,
    pub(super) spawn_drain: Option<u64>,
}

pub(super) enum PopOutcome {
    WaitSteer(watch::Receiver<bool>),
    Run {
        item: QueuedTurn,
        event: EngineStreamEvent,
    },
    Stop {
        event: Option<EngineStreamEvent>,
    },
}

fn to_summaries(queue: &VecDeque<QueuedTurn>) -> Vec<QueuedTurnSummary> {
    queue
        .iter()
        .map(|item| QueuedTurnSummary {
            queue_id: item.queue_id.clone(),
            content: item.prompt.clone(),
            attachment_count: item.attachments.len(),
            created_at_ms: item.created_at_ms,
        })
        .collect()
}

pub(super) struct ActiveTurnGuard {
    pub(super) runtime: Arc<EngineRuntime>,
    pub(super) thread_id: String,
}

impl ActiveTurnGuard {
    pub(super) fn set_user_node_id(&self, user_node_id: NodeId) {
        self.runtime
            .turn_queues
            .set_active_user_node_id(&self.thread_id, Some(user_node_id.0.to_string()));
    }
}

impl Drop for ActiveTurnGuard {
    fn drop(&mut self) {
        self.runtime.turn_queues.clear_active_turn(&self.thread_id);
    }
}

pub(super) struct DirectTurnGuard {
    pub(super) runtime: Arc<EngineRuntime>,
    pub(super) thread_id: String,
}

impl Drop for DirectTurnGuard {
    fn drop(&mut self) {
        if let Some(ev) = self
            .runtime
            .turn_queues
            .clear_direct_active(&self.thread_id)
        {
            self.runtime.emit_tui(ev);
        }
    }
}

pub(super) struct SteerCancelGuard {
    pub(super) runtime: Arc<EngineRuntime>,
    pub(super) thread_id: String,
    pub(super) queue_id: String,
    pub(super) prev_paused: bool,
    pub(super) committed: bool,
}

impl SteerCancelGuard {
    pub(super) fn commit(mut self) {
        self.committed = true;
        self.runtime
            .turn_queues
            .finish_steer_cancel(&self.thread_id);
    }
}

impl Drop for SteerCancelGuard {
    fn drop(&mut self) {
        if !self.committed {
            let plan = self.runtime.turn_queues.rollback_steer_cancel(
                &self.thread_id,
                &self.queue_id,
                self.prev_paused,
            );
            finish_drain_resume(&self.runtime, self.thread_id.clone(), plan);
        }
    }
}

pub(super) struct WorkerRunningGuard {
    pub(super) runtime: Arc<EngineRuntime>,
    pub(super) thread_id: String,
    pub(super) worker_gen: u64,
    pub(super) active: bool,
}

impl WorkerRunningGuard {
    pub(super) fn disarm(&mut self) {
        self.active = false;
    }
}

impl Drop for WorkerRunningGuard {
    fn drop(&mut self) {
        if self.active {
            self.runtime
                .turn_queues
                .clear_worker_running(&self.thread_id, self.worker_gen);
        }
    }
}

pub(super) struct DeletePauseGuard {
    runtime: Arc<EngineRuntime>,
    ids: Vec<String>,
}

impl Drop for DeletePauseGuard {
    fn drop(&mut self) {
        for id in self.ids.drain(..) {
            let plan = self.runtime.turn_queues.end_delete_pause(&id);
            finish_drain_resume(&self.runtime, id, plan);
        }
    }
}

fn build_drain_resume_plan(
    thread_id: &str,
    entry: &mut ThreadTurnQueueState,
    paused_before: bool,
    force_emit: bool,
    shutting_down: bool,
) -> DrainResumePlan {
    let spawn_drain = (!shutting_down
        && entry.delete_pause_count == 0
        && !entry.worker_running
        && !entry.queue.is_empty()
        && (!entry.paused || entry.queue.iter().any(|q| q.steer)))
    .then(|| start_worker_locked(entry));
    let event = (force_emit || entry.paused != paused_before || spawn_drain.is_some()).then(|| {
        EngineStreamEvent::TurnQueueUpdated {
            thread_id: thread_id.to_string(),
            queued: to_summaries(&entry.queue),
            paused: entry.paused,
        }
    });
    DrainResumePlan { event, spawn_drain }
}

#[derive(Default)]
pub(super) struct TurnQueueRegistry {
    queues: Mutex<HashMap<String, ThreadTurnQueueState>>,
    shutting_down: AtomicBool,
}

impl TurnQueueRegistry {
    fn lock_queues(
        &self,
    ) -> Result<std::sync::MutexGuard<'_, HashMap<String, ThreadTurnQueueState>>, EngineError> {
        self.queues
            .lock()
            .map_err(|_| EngineError::Storage("turn queue registry poisoned".to_string()))
    }

    pub(super) fn set_active_user_node_id(&self, thread_id: &str, user_node_id: Option<String>) {
        if let Ok(mut map) = self.queues.lock() {
            let entry = map.entry(thread_id.to_string()).or_default();
            entry.active_user_node_id = user_node_id;
        }
    }

    pub(super) fn clear_active_turn(&self, thread_id: &str) {
        if let Ok(mut map) = self.queues.lock() {
            if let Some(entry) = map.get_mut(thread_id) {
                entry.active_queue_id = None;
                entry.active_user_node_id = None;
            }
        }
    }

    pub(super) fn increment_direct_active(&self, thread_id: &str) {
        if let Ok(mut map) = self.queues.lock() {
            let entry = map.entry(thread_id.to_string()).or_default();
            entry.direct_active_count += 1;
        }
    }

    fn clear_direct_active(&self, thread_id: &str) -> Option<EngineStreamEvent> {
        let mut map = self.queues.lock().ok()?;
        let entry = map.get_mut(thread_id)?;
        entry.direct_active_count = entry.direct_active_count.saturating_sub(1);
        if entry.delete_pause_count == 0
            && entry.paused
            && entry.queue.is_empty()
            && !entry.worker_running
            && entry.active_user_node_id.is_none()
            && entry.direct_active_count == 0
        {
            entry.paused = false;
            entry.paused_before_steer = None;
            Some(EngineStreamEvent::TurnQueueUpdated {
                thread_id: thread_id.to_string(),
                queued: Vec::new(),
                paused: false,
            })
        } else {
            None
        }
    }

    pub(super) fn clear_worker_running(&self, thread_id: &str, worker_gen: u64) {
        if let Ok(mut map) = self.queues.lock() {
            if let Some(entry) = map.get_mut(thread_id) {
                if entry.worker_running && entry.worker_gen == worker_gen {
                    entry.worker_running = false;
                    entry.active_queue_id = None;
                    entry.worker_abort = None;
                }
            }
        }
    }

    pub(super) fn register_worker_abort(
        &self,
        thread_id: &str,
        worker_gen: u64,
        handle: AbortHandle,
    ) {
        if let Ok(mut map) = self.queues.lock() {
            if let Some(entry) = map.get_mut(thread_id) {
                if entry.worker_running && entry.worker_gen == worker_gen {
                    entry.worker_abort = Some(handle);
                }
            }
        }
    }

    fn finish_steer_cancel(&self, thread_id: &str) {
        if let Ok(mut map) = self.queues.lock() {
            if let Some(entry) = map.get_mut(thread_id) {
                entry.steer_cancel_count = entry.steer_cancel_count.saturating_sub(1);
                if entry.steer_cancel_count == 0 {
                    let _ = entry.steer_watch.send(false);
                }
            }
        }
    }

    pub(super) fn is_worker_active(&self, thread_id: &str, worker_gen: u64) -> bool {
        if self.shutting_down.load(Ordering::Acquire) {
            return false;
        }
        let Ok(map) = self.queues.lock() else {
            return false;
        };
        map.get(thread_id)
            .is_some_and(|e| e.worker_running && e.worker_gen == worker_gen)
    }

    fn rollback_steer_cancel(
        &self,
        thread_id: &str,
        queue_id: &str,
        prev_paused: bool,
    ) -> DrainResumePlan {
        let Ok(mut map) = self.queues.lock() else {
            return DrainResumePlan {
                event: None,
                spawn_drain: None,
            };
        };
        let Some(entry) = map.get_mut(thread_id) else {
            return DrainResumePlan {
                event: None,
                spawn_drain: None,
            };
        };
        entry.steer_cancel_count = entry.steer_cancel_count.saturating_sub(1);
        if entry.steer_cancel_count == 0 {
            let _ = entry.steer_watch.send(false);
        }
        let removed = if let Some(pos) = entry.queue.iter().position(|q| q.queue_id == queue_id) {
            entry.queue.remove(pos);
            true
        } else {
            false
        };
        let paused_before = entry.paused;
        if removed && !entry.queue.iter().any(|q| q.steer) {
            let restore = entry.paused_before_steer.take().unwrap_or(prev_paused);
            if entry.delete_pause_count == 0 {
                entry.paused = if entry.queue.is_empty() {
                    false
                } else {
                    restore
                };
            } else {
                entry.paused_before_delete = if entry.queue.is_empty() {
                    false
                } else {
                    restore
                };
            }
        } else if entry.delete_pause_count == 0
            && entry.queue.is_empty()
            && !entry.worker_running
            && entry.active_user_node_id.is_none()
            && entry.direct_active_count == 0
        {
            entry.paused = false;
            entry.paused_before_steer = None;
        }
        let shutting_down = self.shutting_down.load(Ordering::Acquire);
        build_drain_resume_plan(thread_id, entry, paused_before, removed, shutting_down)
    }

    pub(super) fn enqueue(
        &self,
        thread_id: &str,
        item: QueuedTurn,
    ) -> Result<EnqueuePlan, EngineError> {
        let mut map = self.lock_queues()?;
        let shutting_down = self.shutting_down.load(Ordering::Acquire);
        let entry = map.entry(thread_id.to_string()).or_default();
        if entry.delete_pause_count == 0
            && entry.paused
            && entry.queue.is_empty()
            && !entry.worker_running
            && entry.active_user_node_id.is_none()
            && entry.direct_active_count == 0
        {
            entry.paused = false;
            entry.paused_before_steer = None;
        }
        let busy = entry.worker_running
            || entry.active_user_node_id.is_some()
            || entry.direct_active_count > 0;
        if !shutting_down && !busy && !entry.paused {
            let worker_gen = start_worker_locked(entry);
            entry.active_queue_id = Some(item.queue_id.clone());
            return Ok(EnqueuePlan::StartImmediately { item, worker_gen });
        }
        entry.queue.push_back(item);
        let spawn_drain = (!shutting_down && !entry.worker_running && !entry.paused)
            .then(|| start_worker_locked(entry));
        let event = EngineStreamEvent::TurnQueueUpdated {
            thread_id: thread_id.to_string(),
            queued: to_summaries(&entry.queue),
            paused: entry.paused,
        };
        Ok(EnqueuePlan::Queued { event, spawn_drain })
    }

    pub(super) fn steer(
        &self,
        thread_id: &str,
        item: QueuedTurn,
    ) -> Result<SteerPlan, EngineError> {
        let mut map = self.lock_queues()?;
        let shutting_down = self.shutting_down.load(Ordering::Acquire);
        let entry = map.entry(thread_id.to_string()).or_default();
        let busy = entry.worker_running
            || entry.active_user_node_id.is_some()
            || entry.direct_active_count > 0;
        if !shutting_down && !busy && entry.delete_pause_count == 0 {
            let worker_gen = start_worker_locked(entry);
            entry.active_queue_id = Some(item.queue_id.clone());
            return Ok(SteerPlan::StartImmediately { item, worker_gen });
        }
        let effective_paused = if entry.delete_pause_count > 0 {
            entry.paused_before_delete
        } else {
            entry.paused
        };
        let prev_paused = entry.paused_before_steer.unwrap_or(effective_paused);
        if !entry.queue.iter().any(|q| q.steer) {
            entry.paused_before_steer = Some(effective_paused);
        }
        let should_cancel = !shutting_down
            && (entry.active_user_node_id.is_some()
                || entry.active_queue_id.is_some()
                || entry.direct_active_count > 0);
        let insert_idx = entry.queue.iter().take_while(|q| q.steer).count();
        entry.queue.insert(insert_idx, item);
        entry.paused = true;
        if should_cancel {
            entry.steer_cancel_count += 1;
            let _ = entry.steer_watch.send(true);
        }
        let spawn_drain =
            (!shutting_down && !entry.worker_running && entry.delete_pause_count == 0)
                .then(|| start_worker_locked(entry));
        let event = EngineStreamEvent::TurnQueueUpdated {
            thread_id: thread_id.to_string(),
            queued: to_summaries(&entry.queue),
            paused: entry.paused,
        };
        Ok(SteerPlan::Queued {
            event,
            spawn_drain,
            cancel_prev_paused: should_cancel.then_some(prev_paused),
        })
    }

    pub(super) fn edit(
        &self,
        thread_id: &str,
        queue_id: &str,
        prompt: &str,
    ) -> Result<EngineStreamEvent, EngineError> {
        let mut map = self.lock_queues()?;
        let Some(entry) = map.get_mut(thread_id) else {
            return Err(EngineError::NotFound(format!("queued turn {queue_id}")));
        };
        let Some(item) = entry.queue.iter_mut().find(|q| q.queue_id == queue_id) else {
            return Err(EngineError::NotFound(format!("queued turn {queue_id}")));
        };
        if prompt.is_empty() && item.attachments.is_empty() {
            return Err(EngineError::InvalidParams(
                "prompt must not be empty".to_string(),
            ));
        }
        item.prompt = prompt.to_string();
        Ok(EngineStreamEvent::TurnQueueUpdated {
            thread_id: thread_id.to_string(),
            queued: to_summaries(&entry.queue),
            paused: entry.paused,
        })
    }

    pub(super) fn remove(
        &self,
        thread_id: &str,
        queue_id: &str,
    ) -> Result<(RemovedQueuedTurn, DrainResumePlan), EngineError> {
        let mut map = self.lock_queues()?;
        let Some(entry) = map.get_mut(thread_id) else {
            return Err(EngineError::NotFound(format!("queued turn {queue_id}")));
        };
        let Some(pos) = entry.queue.iter().position(|q| q.queue_id == queue_id) else {
            return Err(EngineError::NotFound(format!("queued turn {queue_id}")));
        };
        let paused_before = entry.paused;
        let removed_item = entry
            .queue
            .remove(pos)
            .ok_or_else(|| EngineError::NotFound(format!("queued turn {queue_id}")))?;
        if entry.delete_pause_count == 0 {
            if entry.queue.is_empty()
                && !entry.worker_running
                && entry.active_user_node_id.is_none()
                && entry.direct_active_count == 0
            {
                entry.paused = false;
                entry.paused_before_steer = None;
            } else if removed_item.steer && !entry.queue.iter().any(|q| q.steer) {
                let restore = entry.paused_before_steer.take().unwrap_or(false);
                entry.paused = if entry.queue.is_empty() {
                    false
                } else {
                    restore
                };
            }
        } else if removed_item.steer && !entry.queue.iter().any(|q| q.steer) {
            if let Some(restore) = entry.paused_before_steer.take() {
                entry.paused_before_delete = if entry.queue.is_empty() {
                    false
                } else {
                    restore
                };
            }
        }
        let shutting_down = self.shutting_down.load(Ordering::Acquire);
        let plan = build_drain_resume_plan(thread_id, entry, paused_before, true, shutting_down);
        let removed = RemovedQueuedTurn {
            queue_id: removed_item.queue_id,
            content: removed_item.prompt,
            attachments: removed_item.attachments,
        };
        Ok((removed, plan))
    }

    pub(super) fn resume(
        &self,
        thread_id: &str,
    ) -> Result<(EngineStreamEvent, Option<u64>), EngineError> {
        let mut map = self.lock_queues()?;
        let entry = map.entry(thread_id.to_string()).or_default();
        let paused_before = entry.paused;
        if entry.delete_pause_count == 0 {
            entry.paused = false;
        } else {
            entry.paused_before_delete = false;
        }
        if entry.paused_before_steer.is_some() {
            entry.paused_before_steer = Some(false);
        }
        let shutting_down = self.shutting_down.load(Ordering::Acquire);
        let plan = build_drain_resume_plan(thread_id, entry, paused_before, true, shutting_down);
        let event = plan
            .event
            .unwrap_or_else(|| EngineStreamEvent::TurnQueueUpdated {
                thread_id: thread_id.to_string(),
                queued: to_summaries(&entry.queue),
                paused: entry.paused,
            });
        Ok((event, plan.spawn_drain))
    }

    fn pause_entry(&self, thread_id: &str) -> Option<EngineStreamEvent> {
        let mut map = self.queues.lock().ok()?;
        let entry = map.get_mut(thread_id)?;
        if entry.queue.is_empty() {
            return None;
        }
        entry.paused = true;
        if entry.paused_before_steer.is_some() {
            entry.paused_before_steer = Some(true);
        }
        if entry.delete_pause_count > 0 {
            entry.paused_before_delete = true;
        }
        Some(EngineStreamEvent::TurnQueueUpdated {
            thread_id: thread_id.to_string(),
            queued: to_summaries(&entry.queue),
            paused: true,
        })
    }

    pub(super) fn pause_on_cancel(&self, thread_id: &str) -> Option<EngineStreamEvent> {
        self.pause_entry(thread_id)
    }

    pub(super) fn pause_on_turn_error(&self, thread_id: &str) -> Option<EngineStreamEvent> {
        self.pause_entry(thread_id)
    }

    pub(super) fn pop_next_runnable(&self, thread_id: &str, worker_gen: u64) -> PopOutcome {
        let Ok(mut map) = self.queues.lock() else {
            return PopOutcome::Stop { event: None };
        };
        let Some(entry) = map.get_mut(thread_id) else {
            return PopOutcome::Stop { event: None };
        };
        if !entry.worker_running || entry.worker_gen != worker_gen {
            return PopOutcome::Stop { event: None };
        }
        if entry.delete_pause_count > 0 {
            entry.worker_running = false;
            entry.active_queue_id = None;
            entry.worker_abort = None;
            return PopOutcome::Stop { event: None };
        }
        if entry.steer_cancel_count > 0 {
            return PopOutcome::WaitSteer(entry.steer_watch.subscribe());
        }
        let next_is_steer = entry.queue.front().is_some_and(|q| q.steer);
        if next_is_steer || (!entry.paused && !entry.queue.is_empty()) {
            if let Some(item) = entry.queue.pop_front() {
                entry.active_queue_id = Some(item.queue_id.clone());
                if item.steer && !entry.queue.iter().any(|q| q.steer) {
                    let restore = entry.paused_before_steer.take().unwrap_or(false);
                    entry.paused = if entry.queue.is_empty() {
                        false
                    } else {
                        restore
                    };
                }
                let event = EngineStreamEvent::TurnQueueUpdated {
                    thread_id: thread_id.to_string(),
                    queued: to_summaries(&entry.queue),
                    paused: entry.paused,
                };
                return PopOutcome::Run { item, event };
            }
        }
        let event = if entry.queue.is_empty() && entry.paused {
            entry.paused = false;
            entry.paused_before_steer = None;
            Some(EngineStreamEvent::TurnQueueUpdated {
                thread_id: thread_id.to_string(),
                queued: Vec::new(),
                paused: false,
            })
        } else {
            None
        };
        entry.worker_running = false;
        entry.active_queue_id = None;
        entry.worker_abort = None;
        PopOutcome::Stop { event }
    }

    pub(super) fn begin_delete_pause(&self, ids: &[String]) {
        if let Ok(mut map) = self.queues.lock() {
            for id in ids {
                let entry = map.entry(id.clone()).or_default();
                if entry.delete_pause_count == 0 {
                    entry.paused_before_delete = entry.paused_before_steer.unwrap_or(entry.paused);
                }
                entry.delete_pause_count += 1;
                entry.paused = true;
            }
        }
    }

    pub(super) fn pause_for_delete(
        runtime: &Arc<EngineRuntime>,
        ids: &[String],
    ) -> DeletePauseGuard {
        runtime.turn_queues.begin_delete_pause(ids);
        DeletePauseGuard {
            runtime: Arc::clone(runtime),
            ids: ids.to_vec(),
        }
    }
    pub(super) fn end_delete_pause(&self, thread_id: &str) -> DrainResumePlan {
        let Ok(mut map) = self.queues.lock() else {
            return DrainResumePlan {
                event: None,
                spawn_drain: None,
            };
        };
        let Some(entry) = map.get_mut(thread_id) else {
            return DrainResumePlan {
                event: None,
                spawn_drain: None,
            };
        };
        let paused_before = entry.paused;
        entry.delete_pause_count = entry.delete_pause_count.saturating_sub(1);
        if entry.delete_pause_count == 0 {
            entry.paused = if entry.queue.iter().any(|q| q.steer) {
                true
            } else {
                entry.paused_before_delete
            };
            entry.paused_before_delete = false;
            if entry.paused
                && entry.queue.is_empty()
                && !entry.worker_running
                && entry.active_user_node_id.is_none()
                && entry.direct_active_count == 0
            {
                entry.paused = false;
                entry.paused_before_steer = None;
            }
        }
        let shutting_down = self.shutting_down.load(Ordering::Acquire);
        build_drain_resume_plan(thread_id, entry, paused_before, false, shutting_down)
    }
    pub(super) fn clear_for_thread(&self, thread_id: &str) {
        if let Ok(mut map) = self.queues.lock() {
            if let Some(entry) = map.get_mut(thread_id) {
                entry.queue.clear();
                entry.paused_before_steer = None;
                entry.paused_before_delete = false;
                if entry.delete_pause_count == 0 {
                    entry.paused = false;
                }
            }
        }
    }

    pub(super) fn remove_thread(&self, thread_id: &str) {
        if let Ok(mut map) = self.queues.lock() {
            if let Some(mut entry) = map.remove(thread_id) {
                if let Some(handle) = entry.worker_abort.take() {
                    handle.abort();
                }
            }
        }
    }

    pub(super) fn abort_all_workers(&self) {
        if let Ok(mut map) = self.queues.lock() {
            self.shutting_down.store(true, Ordering::Release);
            for entry in map.values_mut() {
                if let Some(handle) = entry.worker_abort.take() {
                    handle.abort();
                }
                entry.worker_running = false;
                entry.active_queue_id = None;
                entry.active_user_node_id = None;
                entry.direct_active_count = 0;
                entry.steer_cancel_count = 0;
                let _ = entry.steer_watch.send(false);
            }
        }
    }

    pub(super) fn snapshot_all(&self) -> Vec<ThreadQueueSnapshot> {
        let Ok(map) = self.queues.lock() else {
            return Vec::new();
        };
        map.iter()
            .filter(|(_, entry)| {
                !entry.queue.is_empty() || entry.paused || entry.active_user_node_id.is_some()
            })
            .map(|(thread_id, entry)| ThreadQueueSnapshot {
                thread_id: thread_id.clone(),
                queued_turns: to_summaries(&entry.queue),
                paused: entry.paused,
                active_user_node_id: entry.active_user_node_id.clone(),
                turn_started_at_ms: None,
                last_activity_at_ms: None,
            })
            .collect()
    }

    pub(super) fn busy_thread_ids(&self) -> Vec<String> {
        let Ok(map) = self.queues.lock() else {
            return Vec::new();
        };
        map.iter()
            .filter(|&(_, entry)| {
                entry.worker_running
                    || entry.active_user_node_id.is_some()
                    || entry.direct_active_count > 0
            })
            .map(|(tid, _)| tid.clone())
            .collect()
    }
}

#[cfg(test)]
#[path = "turn_queue_tests.rs"]
mod tests;
