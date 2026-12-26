use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use grein_core::model::{NodeId, ThreadId, ThreadKind};
use grein_core::port::dto::{
    EngineStreamEvent, EnqueueTurnResult, ImageAttachment, QueuedTurnSummary, RemovedQueuedTurn,
    ThreadQueueSnapshot,
};
use tokio::sync::{watch, OwnedMutexGuard};
use tokio::task::AbortHandle;

use super::super::types::{now_epoch_ms, parse_typed_id, storage_err, EngineError};
use super::agent_turn_service::AgentTurnService;
use super::{EngineRuntime, StartupCancelGuard};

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

enum EnqueuePlan {
    StartImmediately {
        item: QueuedTurn,
        worker_gen: u64,
    },
    Queued {
        event: EngineStreamEvent,
        spawn_drain: Option<u64>,
    },
}

enum SteerPlan {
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

enum PopOutcome {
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
    runtime: Arc<EngineRuntime>,
    thread_id: String,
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
    runtime: Arc<EngineRuntime>,
    thread_id: String,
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

struct SteerCancelGuard {
    runtime: Arc<EngineRuntime>,
    thread_id: String,
    queue_id: String,
    prev_paused: bool,
    committed: bool,
}

impl SteerCancelGuard {
    fn commit(mut self) {
        self.committed = true;
        self.runtime.turn_queues.finish_steer_cancel(&self.thread_id);
    }
}

impl Drop for SteerCancelGuard {
    fn drop(&mut self) {
        if !self.committed {
            if let Some(ev) = self.runtime.turn_queues.rollback_steer_cancel(
                &self.thread_id,
                &self.queue_id,
                self.prev_paused,
            ) {
                self.runtime.emit_tui(ev);
            }
        }
    }
}

struct WorkerRunningGuard {
    runtime: Arc<EngineRuntime>,
    thread_id: String,
    worker_gen: u64,
    active: bool,
}

impl WorkerRunningGuard {
    fn disarm(&mut self) {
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
            self.runtime.turn_queues.end_delete_pause(&id);
        }
    }
}

#[derive(Default)]
pub(super) struct TurnQueueRegistry {
    queues: Mutex<HashMap<String, ThreadTurnQueueState>>,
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

    fn increment_direct_active(&self, thread_id: &str) {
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
            Some(EngineStreamEvent::TurnQueueUpdated {
                thread_id: thread_id.to_string(),
                queued: Vec::new(),
                paused: false,
            })
        } else {
            None
        }
    }

    fn clear_worker_running(&self, thread_id: &str, worker_gen: u64) {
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

    fn register_worker_abort(&self, thread_id: &str, worker_gen: u64, handle: AbortHandle) {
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

    fn rollback_steer_cancel(
        &self,
        thread_id: &str,
        queue_id: &str,
        prev_paused: bool,
    ) -> Option<EngineStreamEvent> {
        let mut map = self.queues.lock().ok()?;
        let entry = map.get_mut(thread_id)?;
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
        if entry.delete_pause_count == 0 {
            if entry.queue.is_empty()
                && !entry.worker_running
                && entry.active_user_node_id.is_none()
                && entry.direct_active_count == 0
            {
                entry.paused = false;
            } else if !entry.queue.iter().any(|q| q.steer) {
                entry.paused = prev_paused;
            }
        }
        if removed || entry.paused != paused_before {
            Some(EngineStreamEvent::TurnQueueUpdated {
                thread_id: thread_id.to_string(),
                queued: to_summaries(&entry.queue),
                paused: entry.paused,
            })
        } else {
            None
        }
    }

    fn enqueue(&self, thread_id: &str, item: QueuedTurn) -> Result<EnqueuePlan, EngineError> {
        let mut map = self.lock_queues()?;
        let entry = map.entry(thread_id.to_string()).or_default();
        if entry.delete_pause_count == 0
            && entry.paused
            && entry.queue.is_empty()
            && !entry.worker_running
            && entry.active_user_node_id.is_none()
            && entry.direct_active_count == 0
        {
            entry.paused = false;
        }
        let busy = entry.worker_running
            || entry.active_user_node_id.is_some()
            || entry.direct_active_count > 0;
        if !busy && !entry.paused {
            let worker_gen = start_worker_locked(entry);
            entry.active_queue_id = Some(item.queue_id.clone());
            return Ok(EnqueuePlan::StartImmediately { item, worker_gen });
        }
        entry.queue.push_back(item);
        let spawn_drain = (!entry.worker_running && !entry.paused).then(|| start_worker_locked(entry));
        let event = EngineStreamEvent::TurnQueueUpdated {
            thread_id: thread_id.to_string(),
            queued: to_summaries(&entry.queue),
            paused: entry.paused,
        };
        Ok(EnqueuePlan::Queued { event, spawn_drain })
    }

    fn steer(&self, thread_id: &str, item: QueuedTurn) -> Result<SteerPlan, EngineError> {
        let mut map = self.lock_queues()?;
        let entry = map.entry(thread_id.to_string()).or_default();
        let busy = entry.worker_running
            || entry.active_user_node_id.is_some()
            || entry.direct_active_count > 0;
        if !busy && entry.delete_pause_count == 0 {
            let worker_gen = start_worker_locked(entry);
            entry.active_queue_id = Some(item.queue_id.clone());
            return Ok(SteerPlan::StartImmediately { item, worker_gen });
        }
        let prev_paused = entry.paused;
        let should_cancel = entry.active_user_node_id.is_some()
            || entry.active_queue_id.is_some()
            || entry.direct_active_count > 0;
        let insert_idx = entry.queue.iter().take_while(|q| q.steer).count();
        entry.queue.insert(insert_idx, item);
        entry.paused = true;
        if should_cancel {
            entry.steer_cancel_count += 1;
            let _ = entry.steer_watch.send(true);
        }
        let spawn_drain = (!entry.worker_running && entry.delete_pause_count == 0)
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

    fn edit(&self, thread_id: &str, queue_id: &str, prompt: &str) -> Result<EngineStreamEvent, EngineError> {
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

    fn remove(
        &self,
        thread_id: &str,
        queue_id: &str,
    ) -> Result<(RemovedQueuedTurn, EngineStreamEvent), EngineError> {
        let mut map = self.lock_queues()?;
        let Some(entry) = map.get_mut(thread_id) else {
            return Err(EngineError::NotFound(format!("queued turn {queue_id}")));
        };
        let Some(pos) = entry.queue.iter().position(|q| q.queue_id == queue_id) else {
            return Err(EngineError::NotFound(format!("queued turn {queue_id}")));
        };
        let removed_item = entry
            .queue
            .remove(pos)
            .ok_or_else(|| EngineError::NotFound(format!("queued turn {queue_id}")))?;
        if entry.delete_pause_count == 0
            && entry.queue.is_empty()
            && !entry.worker_running
            && entry.active_user_node_id.is_none()
            && entry.direct_active_count == 0
        {
            entry.paused = false;
        }
        let event = EngineStreamEvent::TurnQueueUpdated {
            thread_id: thread_id.to_string(),
            queued: to_summaries(&entry.queue),
            paused: entry.paused,
        };
        let removed = RemovedQueuedTurn {
            queue_id: removed_item.queue_id,
            content: removed_item.prompt,
            attachments: removed_item.attachments,
        };
        Ok((removed, event))
    }

    fn resume(&self, thread_id: &str) -> Result<(EngineStreamEvent, Option<u64>), EngineError> {
        let mut map = self.lock_queues()?;
        let entry = map.entry(thread_id.to_string()).or_default();
        if entry.delete_pause_count == 0 {
            entry.paused = false;
        }
        let spawn_drain = (!entry.worker_running && !entry.paused && !entry.queue.is_empty())
            .then(|| start_worker_locked(entry));
        let event = EngineStreamEvent::TurnQueueUpdated {
            thread_id: thread_id.to_string(),
            queued: to_summaries(&entry.queue),
            paused: entry.paused,
        };
        Ok((event, spawn_drain))
    }

    pub(super) fn pause_on_cancel(&self, thread_id: &str) -> Option<EngineStreamEvent> {
        let mut map = self.queues.lock().ok()?;
        let entry = map.get_mut(thread_id)?;
        let in_flight = entry.worker_running
            || entry.active_user_node_id.is_some()
            || entry.direct_active_count > 0;
        if !in_flight && entry.queue.is_empty() {
            return None;
        }
        let changed = !entry.paused;
        entry.paused = true;
        if changed || !entry.queue.is_empty() {
            Some(EngineStreamEvent::TurnQueueUpdated {
                thread_id: thread_id.to_string(),
                queued: to_summaries(&entry.queue),
                paused: true,
            })
        } else {
            None
        }
    }

    fn pause_on_turn_error(&self, thread_id: &str) -> Option<EngineStreamEvent> {
        let mut map = self.queues.lock().ok()?;
        let entry = map.get_mut(thread_id)?;
        if entry.queue.is_empty() {
            return None;
        }
        entry.paused = true;
        Some(EngineStreamEvent::TurnQueueUpdated {
            thread_id: thread_id.to_string(),
            queued: to_summaries(&entry.queue),
            paused: true,
        })
    }

    fn pop_next_runnable(&self, thread_id: &str, worker_gen: u64) -> PopOutcome {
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
                if item.steer && entry.queue.is_empty() {
                    entry.paused = false;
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

    pub(super) fn pause_for_delete(runtime: &Arc<EngineRuntime>, ids: &[String]) -> DeletePauseGuard {
        if let Ok(mut map) = runtime.turn_queues.queues.lock() {
            for id in ids {
                let entry = map.entry(id.clone()).or_default();
                if entry.delete_pause_count == 0 {
                    entry.paused_before_delete = entry.paused;
                }
                entry.delete_pause_count += 1;
                entry.paused = true;
            }
        }
        DeletePauseGuard { runtime: Arc::clone(runtime), ids: ids.to_vec() }
    }
    pub(super) fn end_delete_pause(&self, thread_id: &str) {
        if let Ok(mut map) = self.queues.lock() {
            if let Some(entry) = map.get_mut(thread_id) {
                entry.delete_pause_count = entry.delete_pause_count.saturating_sub(1);
                if entry.delete_pause_count == 0 {
                    entry.paused = entry.paused_before_delete;
                }
            }
        }
    }
    pub(super) fn clear_for_thread(&self, thread_id: &str) {
        if let Ok(mut map) = self.queues.lock() {
            if let Some(entry) = map.get_mut(thread_id) {
                entry.queue.clear();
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

impl AgentTurnService {
    pub(super) fn canonical_agent_thread_id(&self, thread_id: &str) -> Result<(ThreadId, String), EngineError> {
        let tid: ThreadId = parse_typed_id(thread_id)
            .ok_or_else(|| EngineError::NotFound(format!("thread {thread_id}")))?;
        let thread = self
            .runtime
            .storage
            .get_thread(&tid)
            .map_err(storage_err)?
            .ok_or_else(|| EngineError::NotFound(format!("thread {thread_id}")))?;
        if thread.kind != ThreadKind::Agent {
            return Err(EngineError::InvalidParams(format!(
                "cannot send agent prompt to a {} thread",
                thread.kind
            )));
        }
        Ok((tid, tid.0.to_string()))
    }

    pub(super) fn begin_active_turn_guard(&self, thread_id: &str) -> ActiveTurnGuard {
        ActiveTurnGuard {
            runtime: Arc::clone(&self.runtime),
            thread_id: thread_id.to_string(),
        }
    }

    pub(super) fn begin_direct_turn_guard(&self, thread_id: &str) -> DirectTurnGuard {
        self.runtime.turn_queues.increment_direct_active(thread_id);
        DirectTurnGuard {
            runtime: Arc::clone(&self.runtime),
            thread_id: thread_id.to_string(),
        }
    }

    fn spawn_queue_worker(
        &self,
        thread_id: String,
        worker_gen: u64,
        initial_item: Option<(QueuedTurn, StartupCancelGuard)>,
    ) {
        let runtime = Arc::clone(&self.runtime);
        let profile_service = self.profile_service.clone();
        let tid_for_reg = thread_id.clone();
        let handle = tokio::spawn(async move {
            let service = AgentTurnService::new(Arc::clone(&runtime), profile_service);
            let mut running_guard = WorkerRunningGuard {
                runtime: Arc::clone(&runtime),
                thread_id: thread_id.clone(),
                worker_gen,
                active: true,
            };

            if let Some((item, cancel_guard)) = initial_item {
                if let Ok(guard) = runtime.acquire_thread_turn_lock(&thread_id).await {
                    if service
                        .execute_queued_turn_with_guard(&thread_id, item, guard, Some(cancel_guard))
                        .await
                        .is_err()
                    {
                        if let Some(ev) = runtime.turn_queues.pause_on_turn_error(&thread_id) {
                            runtime.emit_tui(ev);
                        }
                    }
                }
            }

            loop {
                let Ok(guard) = runtime.acquire_thread_turn_lock(&thread_id).await else {
                    break;
                };
                match runtime.turn_queues.pop_next_runnable(&thread_id, worker_gen) {
                    PopOutcome::WaitSteer(mut rx) => {
                        drop(guard);
                        if rx.wait_for(|cancelling| !*cancelling).await.is_err() {
                            break;
                        }
                    }
                    PopOutcome::Run { item, event } => {
                        let startup_cancel =
                            StartupCancelGuard::new(Arc::clone(&runtime), &thread_id);
                        runtime.emit_tui(event);
                        if service
                            .execute_queued_turn_with_guard(
                                &thread_id,
                                item,
                                guard,
                                Some(startup_cancel),
                            )
                            .await
                            .is_err()
                        {
                            if let Some(ev) = runtime.turn_queues.pause_on_turn_error(&thread_id) {
                                runtime.emit_tui(ev);
                            }
                        }
                    }
                    PopOutcome::Stop { event } => {
                        if let Some(ev) = event {
                            runtime.emit_tui(ev);
                        }
                        running_guard.disarm();
                        drop(guard);
                        break;
                    }
                }
            }
        });
        self.runtime
            .turn_queues
            .register_worker_abort(&tid_for_reg, worker_gen, handle.abort_handle());
    }

    async fn execute_queued_turn_with_guard(
        &self,
        thread_id: &str,
        item: QueuedTurn,
        turn_guard: OwnedMutexGuard<()>,
        pre_registered_cancel: Option<StartupCancelGuard>,
    ) -> Result<(), EngineError> {
        self.send_turn_inner_with_guard(
            thread_id,
            &item.prompt,
            &item.attachments,
            Some(item.queue_id),
            turn_guard,
            pre_registered_cancel,
        )
        .await
        .map(|_| ())
    }

    pub(super) async fn enqueue_thread_turn(
        &self,
        thread_id: &str,
        prompt: &str,
        attachments: &[ImageAttachment],
    ) -> Result<EnqueueTurnResult, EngineError> {
        if prompt.is_empty() && attachments.is_empty() {
            return Err(EngineError::InvalidParams(
                "prompt must not be empty".to_string(),
            ));
        }
        let (_, canonical_id) = self.canonical_agent_thread_id(thread_id)?;
        let queue_id = NodeId::new().0.to_string();
        let item = QueuedTurn {
            queue_id: queue_id.clone(),
            prompt: prompt.to_string(),
            attachments: attachments.to_vec(),
            created_at_ms: now_epoch_ms(),
            steer: false,
        };
        match self.runtime.turn_queues.enqueue(&canonical_id, item)? {
            EnqueuePlan::StartImmediately { item, worker_gen } => {
                let cancel_guard =
                    StartupCancelGuard::new(Arc::clone(&self.runtime), &canonical_id);
                self.spawn_queue_worker(canonical_id, worker_gen, Some((item, cancel_guard)));
                Ok(EnqueueTurnResult {
                    queue_id,
                    started: true,
                })
            }
            EnqueuePlan::Queued { event, spawn_drain } => {
                self.runtime.emit_tui(event);
                if let Some(worker_gen) = spawn_drain {
                    self.spawn_queue_worker(canonical_id, worker_gen, None);
                }
                Ok(EnqueueTurnResult {
                    queue_id,
                    started: false,
                })
            }
        }
    }

    pub(super) async fn edit_queued_turn(
        &self,
        thread_id: &str,
        queue_id: &str,
        prompt: &str,
    ) -> Result<(), EngineError> {
        let (_, canonical_id) = self.canonical_agent_thread_id(thread_id)?;
        let event = self
            .runtime
            .turn_queues
            .edit(&canonical_id, queue_id, prompt)?;
        self.runtime.emit_tui(event);
        Ok(())
    }

    pub(super) async fn remove_queued_turn(
        &self,
        thread_id: &str,
        queue_id: &str,
    ) -> Result<RemovedQueuedTurn, EngineError> {
        let (_, canonical_id) = self.canonical_agent_thread_id(thread_id)?;
        let (removed, event) = self.runtime.turn_queues.remove(&canonical_id, queue_id)?;
        self.runtime.emit_tui(event);
        Ok(removed)
    }

    pub(super) async fn resume_turn_queue(&self, thread_id: &str) -> Result<(), EngineError> {
        let (_, canonical_id) = self.canonical_agent_thread_id(thread_id)?;
        let (event, spawn_drain) = self.runtime.turn_queues.resume(&canonical_id)?;
        self.runtime.emit_tui(event);
        if let Some(worker_gen) = spawn_drain {
            self.spawn_queue_worker(canonical_id, worker_gen, None);
        }
        Ok(())
    }

    pub(super) async fn steer_thread_turn(
        &self,
        thread_id: &str,
        prompt: &str,
        attachments: &[ImageAttachment],
    ) -> Result<EnqueueTurnResult, EngineError> {
        if prompt.is_empty() && attachments.is_empty() {
            return Err(EngineError::InvalidParams(
                "prompt must not be empty".to_string(),
            ));
        }
        let (_, canonical_id) = self.canonical_agent_thread_id(thread_id)?;
        let queue_id = NodeId::new().0.to_string();
        let item = QueuedTurn {
            queue_id: queue_id.clone(),
            prompt: prompt.to_string(),
            attachments: attachments.to_vec(),
            created_at_ms: now_epoch_ms(),
            steer: true,
        };
        match self.runtime.turn_queues.steer(&canonical_id, item)? {
            SteerPlan::StartImmediately { item, worker_gen } => {
                let cancel_guard =
                    StartupCancelGuard::new(Arc::clone(&self.runtime), &canonical_id);
                self.spawn_queue_worker(canonical_id, worker_gen, Some((item, cancel_guard)));
                Ok(EnqueueTurnResult {
                    queue_id,
                    started: true,
                })
            }
            SteerPlan::Queued {
                event,
                spawn_drain,
                cancel_prev_paused,
            } => {
                let gate = cancel_prev_paused.map(|prev_paused| SteerCancelGuard {
                    runtime: Arc::clone(&self.runtime),
                    thread_id: canonical_id.clone(),
                    queue_id: queue_id.clone(),
                    prev_paused,
                    committed: false,
                });
                self.runtime.emit_tui(event);
                if let Some(worker_gen) = spawn_drain {
                    self.spawn_queue_worker(canonical_id.clone(), worker_gen, None);
                }
                if let Some(gate) = gate {
                    self.cancel_acp_session_only(&canonical_id).await?;
                    gate.commit();
                }
                Ok(EnqueueTurnResult {
                    queue_id,
                    started: false,
                })
            }
        }
    }

    pub(super) async fn list_turn_queues(&self) -> Result<Vec<ThreadQueueSnapshot>, EngineError> {
        Ok(self.runtime.turn_queues.snapshot_all())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dummy_turn(id: &str, steer: bool) -> QueuedTurn {
        QueuedTurn {
            queue_id: id.to_string(),
            prompt: format!("p-{id}"),
            attachments: Vec::new(),
            created_at_ms: 1,
            steer,
        }
    }

    #[tokio::test]
    async fn direct_active_blocks_immediate_enqueue_and_steer_and_worker_gen_rejects_stale() {
        let reg = TurnQueueRegistry::default();
        reg.increment_direct_active("t1");
        assert!(matches!(
            reg.enqueue("t1", dummy_turn("q1", false)).unwrap(),
            EnqueuePlan::Queued { spawn_drain: Some(1), .. }
        ));
        assert!(matches!(
            reg.steer("t1", dummy_turn("q2", true)).unwrap(),
            SteerPlan::Queued {
                spawn_drain: None,
                cancel_prev_paused: Some(false),
                ..
            }
        ));

        let stale_handle = tokio::spawn(async {}).abort_handle();
        let fresh_handle = tokio::spawn(async {}).abort_handle();
        reg.register_worker_abort("t1", 999, stale_handle);
        assert!(reg.lock_queues().unwrap().get("t1").unwrap().worker_abort.is_none());
        reg.register_worker_abort("t1", 1, fresh_handle);
        assert!(reg.lock_queues().unwrap().get("t1").unwrap().worker_abort.is_some());

        reg.clear_worker_running("t1", 999);
        assert!(reg.lock_queues().unwrap().get("t1").unwrap().worker_running);
        assert!(matches!(
            reg.pop_next_runnable("t1", 999),
            PopOutcome::Stop { event: None }
        ));
        assert!(reg.lock_queues().unwrap().get("t1").unwrap().worker_running);

        reg.finish_steer_cancel("t1");
        assert!(matches!(
            reg.pop_next_runnable("t1", 1),
            PopOutcome::Run { item, .. } if item.queue_id == "q2"
        ));
    }
}
