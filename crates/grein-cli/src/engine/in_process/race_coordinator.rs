use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use grein_core::model::{RaceId, ThreadId};
use grein_core::port::dto::{
    EngineStreamEvent, LiveThreadPhase, RaceSnapshot, RaceStatus, RacerSnapshot, RacerStatus,
};
use grein_core::port::outbound::SessionRepository;
use grein_workspace::port::WorktreePatchPort;
use tokio::sync::Notify;
use tokio::task::AbortHandle;

use super::super::types::{now_epoch_ms, parse_typed_id, truncate_chars_with_ellipsis};

const RACE_DELTA_DEBOUNCE_QUIET: Duration = Duration::from_millis(250);
const RACE_DELTA_MAX_BURST_WAIT: Duration = Duration::from_millis(1000);
const MAX_THOUGHT_SNIPPET_CHARS: usize = 120;

pub(super) type EventEmitter = Arc<dyn Fn(EngineStreamEvent) + Send + Sync>;

#[derive(Default)]
struct RaceCoordinatorState {
    races: HashMap<RaceId, RaceSnapshot>,
    thread_to_race: HashMap<String, RaceId>,
    dirty_racers: HashSet<String>,
}

struct RaceCoordinatorShared {
    storage: Arc<dyn SessionRepository>,
    worktree_patch: Arc<dyn WorktreePatchPort>,
    emitter: EventEmitter,
    state: Mutex<RaceCoordinatorState>,
    notify: Arc<Notify>,
    urgent: AtomicBool,
    has_active_races: AtomicBool,
    shutdown: AtomicBool,
}

pub(in crate::engine) struct RaceCoordinatorHost {
    shared: Arc<RaceCoordinatorShared>,
    worker: Mutex<Option<AbortHandle>>,
}

impl Drop for RaceCoordinatorHost {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl RaceCoordinatorHost {
    pub(super) fn new(
        storage: Arc<dyn SessionRepository>,
        worktree_patch: Arc<dyn WorktreePatchPort>,
        emitter: EventEmitter,
    ) -> Self {
        let mut initial = RaceCoordinatorState::default();
        if let Ok(persisted) = storage.list_races() {
            for race in persisted {
                let race_id = race.id;
                for racer in &race.racers {
                    initial
                        .thread_to_race
                        .insert(racer.thread_id.0.to_string(), race_id);
                }
                initial.races.insert(race_id, race);
            }
        }

        let has_active_races = initial.races.values().any(|r| !r.status.is_terminal());

        Self {
            shared: Arc::new(RaceCoordinatorShared {
                storage,
                worktree_patch,
                emitter,
                state: Mutex::new(initial),
                notify: Arc::new(Notify::new()),
                urgent: AtomicBool::new(false),
                has_active_races: AtomicBool::new(has_active_races),
                shutdown: AtomicBool::new(false),
            }),
            worker: Mutex::new(None),
        }
    }

    pub(super) fn shutdown(&self) {
        self.shared.shutdown.store(true, Ordering::Release);
        self.shared.notify.notify_waiters();
        let mut guard = self.worker.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(handle) = guard.take() {
            handle.abort();
        }
    }

    pub(super) fn get_race(&self, race_id: &RaceId) -> Option<RaceSnapshot> {
        let cached = {
            let guard = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.races.get(race_id).cloned()
        };
        if cached.is_some() {
            return cached;
        }
        let persisted = self.shared.storage.get_race(race_id).ok().flatten()?;
        let mut guard = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        for racer in &persisted.racers {
            guard
                .thread_to_race
                .insert(racer.thread_id.0.to_string(), persisted.id);
        }
        guard.races.insert(persisted.id, persisted.clone());
        sync_has_active_races(&self.shared, &guard);
        Some(persisted)
    }

    pub(super) fn list_races(&self) -> Vec<RaceSnapshot> {
        if let Ok(persisted) = self.shared.storage.list_races() {
            let mut guard = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            for race in &persisted {
                if !guard.races.contains_key(&race.id) {
                    for racer in &race.racers {
                        guard
                            .thread_to_race
                            .insert(racer.thread_id.0.to_string(), race.id);
                    }
                    guard.races.insert(race.id, race.clone());
                }
            }
        }
        let guard = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        sync_has_active_races(&self.shared, &guard);
        let mut out: Vec<RaceSnapshot> = guard.races.values().cloned().collect();
        out.sort_by_key(|a| std::cmp::Reverse(a.created_at_ms));
        out
    }

    pub(super) fn upsert_and_emit(&self, race: RaceSnapshot) {
        {
            let mut guard = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            for racer in &race.racers {
                guard
                    .thread_to_race
                    .insert(racer.thread_id.0.to_string(), race.id);
            }
            guard.races.insert(race.id, race.clone());
            sync_has_active_races(&self.shared, &guard);
        }
        if let Err(err) = self.shared.storage.upsert_race(&race) {
            tracing::warn!(error = %err, race_id = %race.id, "failed to persist race snapshot");
        }
        (self.shared.emitter)(EngineStreamEvent::RaceUpdated {
            race: Box::new(race),
        });
    }

    pub(super) fn mutate_and_emit<F>(&self, race_id: &RaceId, mutator: F) -> Option<RaceSnapshot>
    where
        F: FnOnce(&mut RaceSnapshot) -> bool,
    {
        let in_cache = {
            let guard = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.races.contains_key(race_id)
        };
        let persisted = if in_cache {
            None
        } else {
            self.shared.storage.get_race(race_id).ok().flatten()
        };

        let (snapshot, changed) = {
            let mut guard = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            if !guard.races.contains_key(race_id) {
                if let Some(race) = persisted {
                    for racer in &race.racers {
                        guard
                            .thread_to_race
                            .insert(racer.thread_id.0.to_string(), race.id);
                    }
                    guard.races.insert(race.id, race);
                }
            }
            let (snapshot, changed) = {
                let race = guard.races.get_mut(race_id)?;
                let changed = mutator(race);
                (race.clone(), changed)
            };
            if changed {
                for racer in &snapshot.racers {
                    guard
                        .thread_to_race
                        .insert(racer.thread_id.0.to_string(), snapshot.id);
                }
            }
            sync_has_active_races(&self.shared, &guard);
            (snapshot, changed)
        };

        if changed {
            if let Err(err) = self.shared.storage.upsert_race(&snapshot) {
                tracing::warn!(error = %err, race_id = %snapshot.id, "failed to persist race snapshot");
            }
            (self.shared.emitter)(EngineStreamEvent::RaceUpdated {
                race: Box::new(snapshot.clone()),
            });
        }

        Some(snapshot)
    }

    pub fn on_stream_event(&self, event: &EngineStreamEvent) {
        if matches!(event, EngineStreamEvent::RaceUpdated { .. }) {
            return;
        }
        if matches!(
            event,
            EngineStreamEvent::StreamChunk { .. } | EngineStreamEvent::ThoughtChunk { .. }
        ) && !self.shared.has_active_races.load(Ordering::Acquire)
        {
            return;
        }

        let now = now_epoch_ms_i64();
        let mut persist_emit: Option<RaceSnapshot> = None;
        let mut queue_delta_for: Option<(String, bool)> = None;

        {
            let mut guard = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            match event {
                EngineStreamEvent::UserTurnStarted { thread_id, .. } => {
                    if let Some((race, idx)) = lookup_racer_mut(&mut guard, thread_id) {
                        if !race.status.is_terminal() {
                            let racer = &mut race.racers[idx];
                            if !racer.status.is_finished() {
                                racer.status = RacerStatus::Running;
                                if racer.started_at_ms.is_none() {
                                    racer.started_at_ms = Some(now);
                                }
                                racer.live_phase = Some(LiveThreadPhase::WaitingForModel {
                                    elapsed_s: racer_elapsed_s(racer, now),
                                });
                                persist_emit = Some(race.clone());
                            }
                        }
                    }
                }
                EngineStreamEvent::ThreadStatusChanged { thread_id, status } => {
                    if let Some((race, idx)) = lookup_racer_mut(&mut guard, thread_id) {
                        if !race.status.is_terminal() {
                            let racer = &mut race.racers[idx];
                            if !racer.status.is_finished()
                                && racer.status == RacerStatus::WaitingPermission
                                && matches!(status.as_str(), "streaming" | "waiting")
                            {
                                racer.status = RacerStatus::Running;
                                racer.live_phase = Some(LiveThreadPhase::Responding {
                                    elapsed_s: racer_elapsed_s(racer, now),
                                });
                                persist_emit = Some(race.clone());
                            }
                        }
                    }
                }
                EngineStreamEvent::StreamChunk { thread_id, .. } => {
                    if let Some((race, idx)) = lookup_racer_mut(&mut guard, thread_id) {
                        if !race.status.is_terminal() {
                            let racer = &mut race.racers[idx];
                            if !racer.status.is_finished()
                                && (racer.status != RacerStatus::Running
                                    || !matches!(
                                        racer.live_phase,
                                        Some(LiveThreadPhase::Responding { .. })
                                    ))
                            {
                                racer.status = RacerStatus::Running;
                                if racer.started_at_ms.is_none() {
                                    racer.started_at_ms = Some(now);
                                }
                                racer.live_phase = Some(LiveThreadPhase::Responding {
                                    elapsed_s: racer_elapsed_s(racer, now),
                                });
                                persist_emit = Some(race.clone());
                            }
                        }
                    }
                }
                EngineStreamEvent::ThoughtChunk { thread_id, content } => {
                    if let Some((race, idx)) = lookup_racer_mut(&mut guard, thread_id) {
                        if !race.status.is_terminal() {
                            let racer = &mut race.racers[idx];
                            if !racer.status.is_finished() {
                                let should_emit = racer.status != RacerStatus::Running
                                    || !matches!(
                                        racer.live_phase,
                                        Some(LiveThreadPhase::Thinking { .. })
                                    );
                                if should_emit {
                                    let snippet = concise_snippet(content);
                                    racer.status = RacerStatus::Running;
                                    if racer.started_at_ms.is_none() {
                                        racer.started_at_ms = Some(now);
                                    }
                                    racer.live_phase = Some(LiveThreadPhase::Thinking {
                                        snippet,
                                        elapsed_s: racer_elapsed_s(racer, now),
                                    });
                                    persist_emit = Some(race.clone());
                                }
                            }
                        }
                    }
                }
                EngineStreamEvent::ToolInvoked {
                    thread_id,
                    tool_name,
                    summary,
                    ..
                } => {
                    if let Some((race, idx)) = lookup_racer_mut(&mut guard, thread_id) {
                        if !race.status.is_terminal() {
                            let racer = &mut race.racers[idx];
                            if !racer.status.is_finished() {
                                racer.status = RacerStatus::Running;
                                if racer.started_at_ms.is_none() {
                                    racer.started_at_ms = Some(now);
                                }
                                racer.live_phase = Some(LiveThreadPhase::RunningTools {
                                    primary_name: tool_name.clone(),
                                    summary: summary.clone(),
                                    extra_count: 0,
                                    live_status: None,
                                    elapsed_s: racer_elapsed_s(racer, now),
                                });
                                persist_emit = Some(race.clone());
                            }
                        }
                    }
                }
                EngineStreamEvent::PermissionRequested {
                    thread_id: Some(thread_id),
                    tool_name,
                    ..
                } => {
                    if let Some((race, idx)) = lookup_racer_mut(&mut guard, thread_id) {
                        if !race.status.is_terminal() {
                            let racer = &mut race.racers[idx];
                            if !racer.status.is_finished() {
                                racer.status = RacerStatus::WaitingPermission;
                                racer.live_phase = Some(LiveThreadPhase::PermissionRequired {
                                    tool_name: tool_name.clone(),
                                });
                                persist_emit = Some(race.clone());
                            }
                        }
                    }
                }
                EngineStreamEvent::ContextUsageUpdated { thread_id, usage } => {
                    if let Some((race, idx)) = lookup_racer_mut(&mut guard, thread_id) {
                        if !race.status.is_terminal() {
                            let racer = &mut race.racers[idx];
                            if usage.used_tokens > racer.input_tokens {
                                racer.input_tokens = usage.used_tokens;
                                persist_emit = Some(race.clone());
                            }
                        }
                    }
                }
                EngineStreamEvent::ToolResult {
                    thread_id,
                    is_error,
                    ..
                } if !*is_error => {
                    let canonical = normalize_thread_id(thread_id);
                    if let Some((race, _)) = lookup_racer_mut(&mut guard, &canonical) {
                        if !race.status.is_terminal() {
                            queue_delta_for = Some((canonical, false));
                        }
                    }
                }
                EngineStreamEvent::TurnCompleted {
                    thread_id,
                    billed_tokens,
                } => {
                    let canonical = normalize_thread_id(thread_id);
                    if let Some((race, idx)) = lookup_racer_mut(&mut guard, &canonical) {
                        if !race.status.is_terminal() {
                            let racer = &mut race.racers[idx];
                            if !racer.status.is_finished() {
                                racer.status = RacerStatus::Completed;
                                racer.live_phase = Some(LiveThreadPhase::Idle);
                                racer.ended_at_ms = Some(now);
                                racer.elapsed_ms = racer
                                    .started_at_ms
                                    .map(|s| u64::try_from(now.saturating_sub(s)).unwrap_or(0));
                            }
                            if let Some(billed) = billed_tokens {
                                if racer.input_tokens == 0 && racer.output_tokens == 0 {
                                    racer.output_tokens = *billed;
                                } else if *billed > racer.input_tokens {
                                    racer.output_tokens = racer
                                        .output_tokens
                                        .max(billed.saturating_sub(racer.input_tokens));
                                }
                            }
                            recompute_race_status(race);
                            persist_emit = Some(race.clone());
                            queue_delta_for = Some((canonical, true));
                        }
                    }
                }
                EngineStreamEvent::TurnCancelled { thread_id, .. } => {
                    if let Some((race, idx)) = lookup_racer_mut(&mut guard, thread_id) {
                        if !race.status.is_terminal() {
                            let racer = &mut race.racers[idx];
                            if !racer.status.is_finished() {
                                racer.status = RacerStatus::Cancelled;
                                racer.live_phase = Some(LiveThreadPhase::Idle);
                                racer.ended_at_ms = Some(now);
                                racer.elapsed_ms = racer
                                    .started_at_ms
                                    .map(|s| u64::try_from(now.saturating_sub(s)).unwrap_or(0));
                                recompute_race_status(race);
                                persist_emit = Some(race.clone());
                            }
                        }
                    }
                }
                EngineStreamEvent::ThreadError { thread_id, message } => {
                    if let Some((race, idx)) = lookup_racer_mut(&mut guard, thread_id) {
                        if !race.status.is_terminal() {
                            let racer = &mut race.racers[idx];
                            if !racer.status.is_finished() {
                                racer.status = RacerStatus::Failed;
                                racer.live_phase = Some(LiveThreadPhase::Error);
                                racer.error = Some(message.clone());
                                racer.ended_at_ms = Some(now);
                                racer.elapsed_ms = racer
                                    .started_at_ms
                                    .map(|s| u64::try_from(now.saturating_sub(s)).unwrap_or(0));
                                recompute_race_status(race);
                                persist_emit = Some(race.clone());
                            }
                        }
                    }
                }
                EngineStreamEvent::ThreadDeleted { thread_id, .. } => {
                    let canonical = normalize_thread_id(thread_id);
                    guard.thread_to_race.remove(&canonical);
                    guard.dirty_racers.remove(&canonical);
                }
                _ => {}
            }
            if persist_emit.is_some() {
                sync_has_active_races(&self.shared, &guard);
            }
        }

        if let Some(race) = persist_emit {
            if let Err(err) = self.shared.storage.upsert_race(&race) {
                tracing::warn!(error = %err, race_id = %race.id, "failed to persist race snapshot");
            }
            (self.shared.emitter)(EngineStreamEvent::RaceUpdated {
                race: Box::new(race),
            });
        }

        if let Some((canonical_thread_id, urgent)) = queue_delta_for {
            self.enqueue_dirty_racer(canonical_thread_id, urgent);
        }
    }

    fn enqueue_dirty_racer(&self, canonical_thread_id: String, urgent: bool) {
        if self.shared.shutdown.load(Ordering::Acquire) {
            return;
        }
        {
            let mut guard = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.dirty_racers.insert(canonical_thread_id);
        }
        if urgent {
            self.shared.urgent.store(true, Ordering::Release);
        }
        self.shared.notify.notify_one();
        self.ensure_worker_started();
    }

    fn ensure_worker_started(&self) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let mut worker_guard = self.worker.lock().unwrap_or_else(|e| e.into_inner());
        if self.shared.shutdown.load(Ordering::Acquire) {
            return;
        }
        if worker_guard.as_ref().is_some_and(|h| !h.is_finished()) {
            return;
        }
        let weak_shared = Arc::downgrade(&self.shared);
        let join_handle = handle.spawn(async move {
            run_delta_worker(weak_shared).await;
        });
        *worker_guard = Some(join_handle.abort_handle());
    }
}

pub(super) fn recompute_race_status(race: &mut RaceSnapshot) {
    if matches!(race.status, RaceStatus::Resolved | RaceStatus::Cancelled) {
        return;
    }
    if race.racers.iter().all(|r| r.status.is_finished()) {
        if race
            .racers
            .iter()
            .any(|r| r.status == RacerStatus::Completed)
        {
            race.status = RaceStatus::Ready;
        } else if race.racers.iter().any(|r| r.status == RacerStatus::Failed) {
            race.status = RaceStatus::Failed;
        } else {
            race.status = RaceStatus::Cancelled;
        }
    }
}

fn sync_has_active_races(shared: &RaceCoordinatorShared, state: &RaceCoordinatorState) {
    let active = state.races.values().any(|r| !r.status.is_terminal());
    shared.has_active_races.store(active, Ordering::Release);
}

fn now_epoch_ms_i64() -> i64 {
    i64::try_from(now_epoch_ms()).unwrap_or(i64::MAX)
}

fn normalize_thread_id(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    parse_typed_id::<ThreadId>(trimmed)
        .map(|tid| tid.0.to_string())
        .unwrap_or_else(|| trimmed.to_string())
}

fn lookup_racer_mut<'a>(
    state: &'a mut RaceCoordinatorState,
    raw_thread_id: &str,
) -> Option<(&'a mut RaceSnapshot, usize)> {
    let canonical = normalize_thread_id(raw_thread_id);
    let race_id = *state.thread_to_race.get(&canonical)?;
    let race = state.races.get_mut(&race_id)?;
    let idx = race
        .racers
        .iter()
        .position(|r| r.thread_id.0.to_string() == canonical)?;
    Some((race, idx))
}

fn racer_elapsed_s(racer: &RacerSnapshot, now_ms: i64) -> u64 {
    racer
        .started_at_ms
        .map(|s| u64::try_from(now_ms.saturating_sub(s)).unwrap_or(0) / 1000)
        .unwrap_or(0)
}

fn concise_snippet(content: &str) -> Option<String> {
    let trimmed = content.trim();
    if trimmed.is_empty() {
        return None;
    }
    let single_line: String = trimmed.split_whitespace().collect::<Vec<_>>().join(" ");
    Some(truncate_chars_with_ellipsis(
        &single_line,
        MAX_THOUGHT_SNIPPET_CHARS,
    ))
}

async fn run_delta_worker(weak_shared: Weak<RaceCoordinatorShared>) {
    loop {
        let Some(shared) = weak_shared.upgrade() else {
            return;
        };
        if shared.shutdown.load(Ordering::Acquire) {
            return;
        }
        let has_dirty = {
            let guard = shared.state.lock().unwrap_or_else(|e| e.into_inner());
            !guard.dirty_racers.is_empty()
        };
        if !has_dirty {
            let notify = Arc::clone(&shared.notify);
            let notified = notify.notified();
            let should_wait = {
                let guard = shared.state.lock().unwrap_or_else(|e| e.into_inner());
                guard.dirty_racers.is_empty() && !shared.shutdown.load(Ordering::Acquire)
            };
            if should_wait {
                drop(shared);
                notified.await;
                continue;
            }
            if shared.shutdown.load(Ordering::Acquire) {
                return;
            }
        }

        if !shared.urgent.swap(false, Ordering::AcqRel) {
            let deadline = tokio::time::Instant::now() + RACE_DELTA_MAX_BURST_WAIT;
            loop {
                if shared.shutdown.load(Ordering::Acquire)
                    || shared.urgent.swap(false, Ordering::AcqRel)
                {
                    break;
                }
                let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
                if remaining.is_zero() {
                    break;
                }
                let quiet_wait = remaining.min(RACE_DELTA_DEBOUNCE_QUIET);
                tokio::select! {
                    _ = shared.notify.notified() => {
                        continue;
                    }
                    _ = tokio::time::sleep(quiet_wait) => {
                        break;
                    }
                }
            }
        }

        if shared.shutdown.load(Ordering::Acquire) {
            return;
        }

        let batch = {
            let mut guard = shared.state.lock().unwrap_or_else(|e| e.into_inner());
            let dirty: Vec<String> = guard.dirty_racers.drain().collect();
            let mut items = Vec::new();
            for tid_str in dirty {
                let Some(&race_id) = guard.thread_to_race.get(&tid_str) else {
                    continue;
                };
                let Some(race) = guard.races.get(&race_id) else {
                    continue;
                };
                if race.status.is_terminal() {
                    continue;
                }
                let Some(racer) = race
                    .racers
                    .iter()
                    .find(|r| r.thread_id.0.to_string() == tid_str)
                else {
                    continue;
                };
                let Some(wt) = racer.worktree_path.as_deref() else {
                    continue;
                };
                items.push((
                    race_id,
                    racer.thread_id,
                    race.base_ref.clone(),
                    PathBuf::from(wt),
                ));
            }
            items
        };

        let mut updated_races: HashMap<RaceId, RaceSnapshot> = HashMap::new();
        for (race_id, thread_id, base_ref, wt_path) in batch {
            if shared.shutdown.load(Ordering::Acquire) {
                return;
            }
            let Ok(stats) = shared
                .worktree_patch
                .compute_delta_from_base(&wt_path, base_ref.as_deref())
                .await
            else {
                continue;
            };
            let mut guard = shared.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(race) = guard.races.get_mut(&race_id) {
                if race.status.is_terminal() {
                    continue;
                }
                if let Some(racer) = race.racers.iter_mut().find(|r| r.thread_id == thread_id) {
                    if racer.files_changed != stats.files_changed
                        || racer.insertions != stats.insertions
                        || racer.deletions != stats.deletions
                    {
                        racer.files_changed = stats.files_changed;
                        racer.insertions = stats.insertions;
                        racer.deletions = stats.deletions;
                        updated_races.insert(race_id, race.clone());
                    }
                }
            }
        }

        for race in updated_races.into_values() {
            if let Err(err) = shared.storage.upsert_race(&race) {
                tracing::warn!(error = %err, race_id = %race.id, "failed to persist race delta");
            }
            (shared.emitter)(EngineStreamEvent::RaceUpdated {
                race: Box::new(race),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn racer_elapsed_s_clamps_backward_clock_step_to_zero() {
        let racer = RacerSnapshot {
            slot: 0,
            thread_id: ThreadId::new_v7(),
            provider_id: None,
            model_override: None,
            effort_override: None,
            label: None,
            worktree_path: None,
            branch_name: None,
            status: RacerStatus::Running,
            live_phase: None,
            started_at_ms: Some(10_000),
            ended_at_ms: None,
            elapsed_ms: None,
            files_changed: 0,
            insertions: 0,
            deletions: 0,
            input_tokens: 0,
            output_tokens: 0,
            preflight: None,
            error: None,
        };
        assert_eq!(racer_elapsed_s(&racer, 5_000), 0);
        assert_eq!(racer_elapsed_s(&racer, 13_500), 3);
    }
}
