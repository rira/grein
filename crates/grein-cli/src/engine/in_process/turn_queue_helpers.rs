use std::sync::Arc;

use grein_core::model::{NodeId, ThreadId, ThreadKind};
use grein_core::port::dto::{
    EnqueueTurnResult, ImageAttachment, RemovedQueuedTurn, ThreadQueueSnapshot,
};
use tokio::sync::OwnedMutexGuard;

use super::super::types::{now_epoch_ms, parse_typed_id, storage_err, EngineError};
use super::agent_turn_service::AgentTurnService;
use super::profile_service::ProfileService;
use super::turn_queue::{
    ActiveTurnGuard, DirectTurnGuard, DrainResumePlan, EnqueuePlan, PopOutcome, QueuedTurn,
    SteerCancelGuard, SteerPlan, WorkerRunningGuard,
};
use super::{EngineRuntime, StartupCancelGuard};

struct AbortOnDrop(Option<tokio::task::AbortHandle>);

impl AbortOnDrop {
    fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        if let Some(handle) = self.0.take() {
            handle.abort();
        }
    }
}

fn spawn_queue_worker_with_handle(
    handle: &tokio::runtime::Handle,
    runtime: Arc<EngineRuntime>,
    profile_service: ProfileService,
    thread_id: String,
    worker_gen: u64,
    initial_item: Option<(QueuedTurn, StartupCancelGuard)>,
) {
    let tid_for_reg = thread_id.clone();
    let runtime_for_reg = Arc::clone(&runtime);
    let inner_rt = Arc::clone(&runtime);
    let inner_tid = thread_id.clone();
    let join_handle = handle.spawn(async move {
        let running_guard = WorkerRunningGuard {
            runtime: Arc::clone(&runtime),
            thread_id: thread_id.clone(),
            worker_gen,
        };
        let inner = tokio::spawn(async move {
            let service = AgentTurnService::new(Arc::clone(&inner_rt), profile_service);
            if let Some((item, cancel_guard)) = initial_item {
                let _ = inner_rt.options_preempts.trigger(&inner_tid);
                let guard_opt = tokio::select! {
                    biased;
                    _ = cancel_guard.cancelled() => None,
                    res = inner_rt.acquire_thread_turn_lock(&inner_tid) => res.ok(),
                };
                if let Some(guard) = guard_opt {
                    if !inner_rt
                        .turn_queues
                        .is_worker_active(&inner_tid, worker_gen)
                    {
                        return;
                    }
                    if cancel_guard.is_cancelled() {
                        drop(guard);
                        if let Some(tid) = parse_typed_id::<ThreadId>(&inner_tid) {
                            let _ =
                                service.finish_startup_cancelled(tid, &inner_tid, NodeId::new());
                        }
                    } else if service
                        .execute_queued_turn_with_guard(&inner_tid, item, guard, Some(cancel_guard))
                        .await
                        .is_err()
                    {
                        if let Some(ev) = inner_rt.turn_queues.pause_on_turn_error(&inner_tid) {
                            inner_rt.emit_tui(ev);
                        }
                    }
                } else if cancel_guard.is_cancelled() {
                    if !inner_rt
                        .turn_queues
                        .is_worker_active(&inner_tid, worker_gen)
                    {
                        return;
                    }
                    if let Some(tid) = parse_typed_id::<ThreadId>(&inner_tid) {
                        let _ = service.finish_startup_cancelled(tid, &inner_tid, NodeId::new());
                    }
                } else {
                    return;
                }
            }

            loop {
                let Ok(guard) = inner_rt.acquire_thread_turn_lock(&inner_tid).await else {
                    break;
                };
                match inner_rt
                    .turn_queues
                    .pop_next_runnable(&inner_tid, worker_gen)
                {
                    PopOutcome::WaitSteer(mut rx) => {
                        drop(guard);
                        if rx.wait_for(|cancelling| !*cancelling).await.is_err() {
                            break;
                        }
                    }
                    PopOutcome::Run { item, event } => {
                        let startup_cancel =
                            StartupCancelGuard::new(Arc::clone(&inner_rt), &inner_tid);
                        inner_rt.emit_tui(event);
                        if service
                            .execute_queued_turn_with_guard(
                                &inner_tid,
                                item,
                                guard,
                                Some(startup_cancel),
                            )
                            .await
                            .is_err()
                        {
                            if let Some(ev) = inner_rt.turn_queues.pause_on_turn_error(&inner_tid) {
                                inner_rt.emit_tui(ev);
                            }
                        }
                    }
                    PopOutcome::Stop { event } => {
                        if let Some(ev) = event {
                            inner_rt.emit_tui(ev);
                        }
                        break;
                    }
                }
            }
        });
        let mut abort_guard = AbortOnDrop(Some(inner.abort_handle()));
        let res = inner.await;
        abort_guard.disarm();
        if let Err(join_err) = res {
            if join_err.is_panic() {
                let msg = format!("queue worker panicked: {join_err}");
                tracing::error!(thread_id = %thread_id, error = %msg, "turn queue worker panicked");
                if let Some(ev) = runtime.turn_queues.pause_on_turn_error(&thread_id) {
                    runtime.emit_tui(ev);
                }
                if let Some(tid) = parse_typed_id::<ThreadId>(&thread_id) {
                    runtime.mark_thread_error(tid, &thread_id, &msg);
                }
                runtime.reconcile_parent_idle(&thread_id, true);
            }
        }
        drop(running_guard);
    });
    runtime_for_reg.turn_queues.register_worker_abort(
        &tid_for_reg,
        worker_gen,
        join_handle.abort_handle(),
    );
}

pub(super) fn finish_drain_resume(
    runtime: &Arc<EngineRuntime>,
    thread_id: String,
    plan: DrainResumePlan,
) {
    if let Some(worker_gen) = plan.spawn_drain {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            runtime
                .turn_queues
                .clear_worker_running(&thread_id, worker_gen);
            return;
        };
        if let Some(ev) = plan.event {
            runtime.emit_tui(ev);
        }
        let profile_service = ProfileService::new(Arc::clone(runtime));
        spawn_queue_worker_with_handle(
            &handle,
            Arc::clone(runtime),
            profile_service,
            thread_id,
            worker_gen,
            None,
        );
    } else if let Some(ev) = plan.event {
        runtime.emit_tui(ev);
    }
}

impl AgentTurnService {
    pub(super) fn canonical_agent_thread_id(
        &self,
        thread_id: &str,
    ) -> Result<(ThreadId, String), EngineError> {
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
        let handle = tokio::runtime::Handle::current();
        spawn_queue_worker_with_handle(
            &handle,
            Arc::clone(&self.runtime),
            self.profile_service.clone(),
            thread_id,
            worker_gen,
            initial_item,
        );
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
        let (removed, plan) = self.runtime.turn_queues.remove(&canonical_id, queue_id)?;
        finish_drain_resume(&self.runtime, canonical_id, plan);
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
        let mut snapshots = self.runtime.turn_queues.snapshot_all();
        let mut activity = self.runtime.in_flight_turns.all_activity_timestamps();
        for snap in &mut snapshots {
            if let Some((started, last)) = activity.remove(&snap.thread_id) {
                snap.turn_started_at_ms = Some(started);
                snap.last_activity_at_ms = Some(last);
            }
        }
        for (thread_id, (started, last)) in activity {
            snapshots.push(ThreadQueueSnapshot {
                thread_id,
                queued_turns: Vec::new(),
                paused: false,
                active_user_node_id: None,
                turn_started_at_ms: Some(started),
                last_activity_at_ms: Some(last),
            });
        }
        Ok(snapshots)
    }
}
