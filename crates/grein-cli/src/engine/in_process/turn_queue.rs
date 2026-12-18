use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use grein_core::model::{NodeId, ThreadId, ThreadKind};
use grein_core::port::dto::{
    EngineStreamEvent, EnqueueTurnResult, ImageAttachment, QueuedTurnSummary, RemovedQueuedTurn,
    ThreadQueueSnapshot,
};
use tokio::sync::OwnedMutexGuard;
use tokio::task::AbortHandle;

use super::super::types::{now_epoch_ms, parse_typed_id, storage_err, EngineError};
use super::agent_turn_service::AgentTurnService;
use super::EngineRuntime;

#[derive(Clone)]
pub(super) struct QueuedTurn {
    pub(super) queue_id: String,
    pub(super) prompt: String,
    pub(super) attachments: Vec<ImageAttachment>,
    pub(super) created_at_ms: u64,
    pub(super) steer: bool,
}

#[derive(Default)]
struct ThreadTurnQueueState {
    queue: VecDeque<QueuedTurn>,
    paused: bool,
    active_queue_id: Option<String>,
    active_user_node_id: Option<String>,
    worker_running: bool,
    worker_abort: Option<AbortHandle>,
}

enum EnqueuePlan {
    StartImmediately(QueuedTurn),
    Queued {
        event: EngineStreamEvent,
        spawn_drain: bool,
    },
}

enum SteerPlan {
    StartImmediately(QueuedTurn),
    QueuedAndCancel {
        event: EngineStreamEvent,
        spawn_drain: bool,
    },
}

enum PopOutcome {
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

struct WorkerRunningGuard {
    runtime: Arc<EngineRuntime>,
    thread_id: String,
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
                .clear_worker_running(&self.thread_id);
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

    fn clear_worker_running(&self, thread_id: &str) {
        if let Ok(mut map) = self.queues.lock() {
            if let Some(entry) = map.get_mut(thread_id) {
                entry.worker_running = false;
                entry.active_queue_id = None;
                entry.worker_abort = None;
            }
        }
    }

    fn register_worker_abort(&self, thread_id: &str, handle: AbortHandle) {
        if let Ok(mut map) = self.queues.lock() {
            if let Some(entry) = map.get_mut(thread_id) {
                if entry.worker_running {
                    entry.worker_abort = Some(handle);
                }
            }
        }
    }

    fn enqueue(&self, thread_id: &str, item: QueuedTurn) -> Result<EnqueuePlan, EngineError> {
        let mut map = self.lock_queues()?;
        let entry = map.entry(thread_id.to_string()).or_default();
        if entry.paused
            && entry.queue.is_empty()
            && !entry.worker_running
            && entry.active_user_node_id.is_none()
        {
            entry.paused = false;
        }
        let busy = entry.worker_running || entry.active_user_node_id.is_some();
        if !busy && !entry.paused {
            entry.worker_running = true;
            entry.active_queue_id = Some(item.queue_id.clone());
            return Ok(EnqueuePlan::StartImmediately(item));
        }
        entry.queue.push_back(item);
        let spawn_drain = !entry.worker_running && !entry.paused;
        if spawn_drain {
            entry.worker_running = true;
        }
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
        let busy = entry.worker_running || entry.active_user_node_id.is_some();
        if !busy {
            entry.worker_running = true;
            entry.active_queue_id = Some(item.queue_id.clone());
            return Ok(SteerPlan::StartImmediately(item));
        }
        let insert_idx = entry.queue.iter().take_while(|q| q.steer).count();
        entry.queue.insert(insert_idx, item);
        entry.paused = true;
        let spawn_drain = !entry.worker_running;
        if spawn_drain {
            entry.worker_running = true;
        }
        let event = EngineStreamEvent::TurnQueueUpdated {
            thread_id: thread_id.to_string(),
            queued: to_summaries(&entry.queue),
            paused: entry.paused,
        };
        Ok(SteerPlan::QueuedAndCancel { event, spawn_drain })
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
        if entry.queue.is_empty() && !entry.worker_running && entry.active_user_node_id.is_none() {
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

    fn resume(&self, thread_id: &str) -> Result<(EngineStreamEvent, bool), EngineError> {
        let mut map = self.lock_queues()?;
        let entry = map.entry(thread_id.to_string()).or_default();
        entry.paused = false;
        let spawn_drain = !entry.worker_running && !entry.queue.is_empty();
        if spawn_drain {
            entry.worker_running = true;
        }
        let event = EngineStreamEvent::TurnQueueUpdated {
            thread_id: thread_id.to_string(),
            queued: to_summaries(&entry.queue),
            paused: false,
        };
        Ok((event, spawn_drain))
    }

    pub(super) fn pause_on_cancel(
        &self,
        thread_id: &str,
        has_active_session: bool,
    ) -> Option<EngineStreamEvent> {
        let mut map = self.queues.lock().ok()?;
        let entry = map.entry(thread_id.to_string()).or_default();
        let busy = has_active_session || entry.worker_running || entry.active_user_node_id.is_some();
        if !busy && entry.queue.is_empty() {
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

    fn pop_next_runnable(&self, thread_id: &str) -> PopOutcome {
        let Ok(mut map) = self.queues.lock() else {
            return PopOutcome::Stop { event: None };
        };
        let Some(entry) = map.get_mut(thread_id) else {
            return PopOutcome::Stop { event: None };
        };
        let next_is_steer = entry.queue.front().is_some_and(|q| q.steer);
        if next_is_steer || (!entry.paused && !entry.queue.is_empty()) {
            let item = entry.queue.pop_front().expect("checked non-empty");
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

    pub(super) fn clear_for_thread(&self, thread_id: &str) {
        if let Ok(mut map) = self.queues.lock() {
            if let Some(entry) = map.get_mut(thread_id) {
                entry.queue.clear();
                entry.paused = false;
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

    fn spawn_queue_worker(&self, thread_id: String, initial_item: Option<QueuedTurn>) {
        let runtime = Arc::clone(&self.runtime);
        let profile_service = self.profile_service.clone();
        let tid_for_reg = thread_id.clone();
        let handle = tokio::spawn(async move {
            let service = AgentTurnService::new(Arc::clone(&runtime), profile_service);
            let mut running_guard = WorkerRunningGuard {
                runtime: Arc::clone(&runtime),
                thread_id: thread_id.clone(),
                active: true,
            };

            if let Some(item) = initial_item {
                if let Ok(guard) = runtime.acquire_thread_turn_lock(&thread_id).await {
                    let _ = service
                        .execute_queued_turn_with_guard(&thread_id, item, guard)
                        .await;
                }
            }

            loop {
                let Ok(guard) = runtime.acquire_thread_turn_lock(&thread_id).await else {
                    break;
                };
                match runtime.turn_queues.pop_next_runnable(&thread_id) {
                    PopOutcome::Run { item, event } => {
                        runtime.emit_tui(event);
                        let _ = service
                            .execute_queued_turn_with_guard(&thread_id, item, guard)
                            .await;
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
            .register_worker_abort(&tid_for_reg, handle.abort_handle());
    }

    async fn execute_queued_turn_with_guard(
        &self,
        thread_id: &str,
        item: QueuedTurn,
        turn_guard: OwnedMutexGuard<()>,
    ) -> Result<(), EngineError> {
        self.send_turn_inner_with_guard(
            thread_id,
            &item.prompt,
            &item.attachments,
            Some(item.queue_id),
            turn_guard,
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
            EnqueuePlan::StartImmediately(item) => {
                self.spawn_queue_worker(canonical_id, Some(item));
                Ok(EnqueueTurnResult {
                    queue_id,
                    started: true,
                })
            }
            EnqueuePlan::Queued { event, spawn_drain } => {
                self.runtime.emit_tui(event);
                if spawn_drain {
                    self.spawn_queue_worker(canonical_id, None);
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
        if spawn_drain {
            self.spawn_queue_worker(canonical_id, None);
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
            SteerPlan::StartImmediately(item) => {
                self.spawn_queue_worker(canonical_id, Some(item));
                Ok(EnqueueTurnResult {
                    queue_id,
                    started: true,
                })
            }
            SteerPlan::QueuedAndCancel { event, spawn_drain } => {
                self.runtime.emit_tui(event);
                if spawn_drain {
                    self.spawn_queue_worker(canonical_id.clone(), None);
                }
                self.cancel_acp_session_only(&canonical_id).await?;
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
