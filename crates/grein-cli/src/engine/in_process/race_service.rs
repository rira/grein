use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use grein_core::blackboard::DecisionLandmark;
use grein_core::model::{RaceId, ThreadId, ThreadKind};
use grein_core::port::dto::{
    EngineStreamEvent, LiveThreadPhase, RaceApplyPreflight, RaceResolutionMode, RaceSnapshot,
    RaceStatus, RacerSnapshot, RacerSpec, RacerStatus, ResolveRaceWinnerRequest,
    ResolveRaceWinnerResult, StartRaceRequest,
};
use grein_workspace::port::{AllocatedWorktree, ApplyPreflightStatus, WorktreeDeltaStats};
use tokio::sync::{oneshot, Mutex as AsyncMutex, OwnedMutexGuard};

use super::super::types::{now_epoch_ms, parse_typed_id, storage_err, EngineError};
use super::agent_turn_service::AgentTurnService;
use super::thread_service::ThreadService;
use super::{EngineRuntime, SessionListenerCmd};

#[derive(Clone)]
pub(super) struct RaceService {
    runtime: Arc<EngineRuntime>,
    thread_service: ThreadService,
    agent_turn_service: AgentTurnService,
    race_locks: Arc<Mutex<HashMap<RaceId, Arc<AsyncMutex<()>>>>>,
}

impl RaceService {
    pub(super) fn new(
        runtime: Arc<EngineRuntime>,
        thread_service: ThreadService,
        agent_turn_service: AgentTurnService,
    ) -> Self {
        Self {
            runtime,
            thread_service,
            agent_turn_service,
            race_locks: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    async fn lock_race(&self, race_id: &RaceId) -> Result<OwnedMutexGuard<()>, EngineError> {
        let mutex = {
            let mut guard = self
                .race_locks
                .lock()
                .map_err(|_| EngineError::Storage("race lock registry poisoned".to_string()))?;
            Arc::clone(
                guard
                    .entry(*race_id)
                    .or_insert_with(|| Arc::new(AsyncMutex::new(()))),
            )
        };
        Ok(mutex.lock_owned().await)
    }

    pub(super) async fn start_race(
        &self,
        req: StartRaceRequest,
    ) -> Result<RaceSnapshot, EngineError> {
        let prompt = req.prompt.trim().to_string();
        if prompt.is_empty() {
            return Err(EngineError::InvalidParams(
                "race prompt must not be empty".to_string(),
            ));
        }
        if !(2..=3).contains(&req.racers.len()) {
            return Err(EngineError::InvalidParams(format!(
                "race requires between 2 and 3 racers (got {})",
                req.racers.len()
            )));
        }

        let parent = self
            .runtime
            .storage
            .get_thread(&req.parent_thread_id)
            .map_err(storage_err)?
            .ok_or_else(|| {
                EngineError::NotFound(format!("parent thread {}", req.parent_thread_id))
            })?;
        if parent.kind != ThreadKind::Agent {
            return Err(EngineError::InvalidParams(format!(
                "cannot start a race from a {} thread",
                parent.kind
            )));
        }

        let resolved_specs = self.validate_and_resolve_specs(&req.racers, parent.agent_provider.as_deref())?;
        let base_cwd = self.runtime.effective_thread_dir(&parent).await;
        let base_cwd_str = base_cwd.to_string_lossy().into_owned();
        let workspace_root = self.runtime.resolve_thread_workspace_root_str(&parent);

        let inspector = Arc::clone(&self.runtime.git_inspector);
        let base_cwd_for_git = base_cwd.clone();
        let (base_ref, base_status) = tokio::task::spawn_blocking(move || {
            let head = inspector.resolve_head_commit(&base_cwd_for_git);
            let status = inspector.inspect_git_status(&base_cwd_for_git);
            (head, status)
        })
        .await
        .map_err(|e| EngineError::Transport(format!("git inspect task failed: {e}")))?;

        let base_branch = base_status.as_ref().and_then(|s| s.branch.clone());
        let base_dirty = base_status.as_ref().is_some_and(|s| s.dirty_count > 0);

        let race_id = RaceId::new_v7();
        let compact_hex = race_id.0.simple().to_string();
        let tail_start = compact_hex.len().saturating_sub(12);
        let short_slug = &compact_hex[tail_start..];
        let parent_id_str = parent.id.0.to_string();
        let created_at_ms = now_epoch_ms_i64();

        let mut created: Vec<(ThreadId, Option<AllocatedWorktree>)> =
            Vec::with_capacity(resolved_specs.len());
        let mut racers: Vec<RacerSnapshot> = Vec::with_capacity(resolved_specs.len());

        for (idx, (spec, provider_id)) in resolved_specs.into_iter().enumerate() {
            let slot = u8::try_from(idx).unwrap_or(u8::MAX);
            let provider_label = spec
                .label
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .or_else(|| provider_id.clone())
                .unwrap_or_else(|| format!("racer {}", idx + 1));
            let title = format!("{} [race #{}: {}]", parent.title, idx + 1, provider_label);

            let forked = match self
                .thread_service
                .fork_thread_with_provider(
                    Some(&parent_id_str),
                    Some(&title),
                    provider_id.as_deref(),
                )
                .await
            {
                Ok(summary) => summary,
                Err(err) => {
                    self.rollback_partial_race(&created).await;
                    return Err(err);
                }
            };

            let Some(racer_tid) = parse_typed_id::<ThreadId>(&forked.thread_id) else {
                self.rollback_partial_race(&created).await;
                return Err(EngineError::Storage(format!(
                    "forked racer thread returned invalid id: {}",
                    forked.thread_id
                )));
            };
            created.push((racer_tid, None));

            let slug = format!("race-{short_slug}-{}", idx + 1);
            let branch_name = format!("grein/{slug}");
            let alloc = match self
                .runtime
                .worktree_patch
                .create_worktree_at_ref(&base_cwd, &slug, &branch_name, base_ref.as_deref())
                .await
            {
                Ok(wt) => wt,
                Err(err) => {
                    self.rollback_partial_race(&created).await;
                    return Err(EngineError::InvalidParams(format!(
                        "failed to create racer worktree for slot {}: {err}",
                        idx + 1
                    )));
                }
            };
            if let Some(last) = created.last_mut() {
                last.1 = Some(alloc.clone());
            }

            let wt_str = alloc.path.to_string_lossy().into_owned();
            if let Err(err) = self
                .runtime
                .storage
                .update_thread_cwd(&racer_tid, Some(&wt_str))
            {
                self.rollback_partial_race(&created).await;
                return Err(storage_err(err));
            }

            if spec.model_override.is_some() || spec.effort_override.is_some() {
                let lock_err = match self.runtime.lock() {
                    Ok(mut state) => {
                        let cfg = state
                            .pending_thread_config
                            .entry(racer_tid.0.to_string())
                            .or_default();
                        if let Some(model) = spec
                            .model_override
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                        {
                            cfg.insert("model".to_string(), model.to_string());
                        }
                        if let Some(effort) = spec
                            .effort_override
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                        {
                            cfg.insert("effort".to_string(), effort.to_string());
                        }
                        None
                    }
                    Err(err) => Some(err),
                };
                if let Some(err) = lock_err {
                    self.rollback_partial_race(&created).await;
                    return Err(err);
                }
            }

            racers.push(RacerSnapshot {
                slot,
                thread_id: racer_tid,
                provider_id: forked.agent_provider.or(provider_id),
                model_override: spec.model_override,
                effort_override: spec.effort_override,
                label: spec.label,
                worktree_path: Some(wt_str),
                branch_name: alloc.branch,
                status: RacerStatus::Pending,
                live_phase: Some(LiveThreadPhase::Connecting { elapsed_s: 0 }),
                started_at_ms: None,
                ended_at_ms: None,
                elapsed_ms: None,
                files_changed: 0,
                insertions: 0,
                deletions: 0,
                input_tokens: 0,
                output_tokens: 0,
                preflight: None,
                error: None,
            });
        }

        let meta = match self.runtime.compute_thread_metadata_async().await {
            Ok(meta) => meta,
            Err(err) => {
                self.rollback_partial_race(&created).await;
                return Err(err);
            }
        };
        self.runtime
            .emit_tui(EngineStreamEvent::ThreadMetadataUpdated { meta });

        let snapshot = RaceSnapshot {
            id: race_id,
            parent_thread_id: parent.id,
            fork_node_id: parent.active_leaf_id,
            prompt: prompt.clone(),
            workspace_root,
            base_cwd: base_cwd_str,
            base_ref,
            base_branch,
            base_dirty,
            status: RaceStatus::Running,
            winner_thread_id: None,
            resolution_mode: None,
            created_at_ms,
            resolved_at_ms: None,
            racers,
        };

        self.runtime.race_coordinator.upsert_and_emit(snapshot.clone());

        for racer in &snapshot.racers {
            let tid_str = racer.thread_id.0.to_string();
            if let Err(err) = self
                .agent_turn_service
                .enqueue_thread_turn(&tid_str, &prompt, &[])
                .await
            {
                self.runtime.emit_tui(EngineStreamEvent::ThreadError {
                    thread_id: tid_str,
                    message: err.to_string(),
                });
            }
        }

        Ok(self
            .runtime
            .race_coordinator
            .get_race(&race_id)
            .unwrap_or(snapshot))
    }

    pub(super) async fn list_races(&self) -> Result<Vec<RaceSnapshot>, EngineError> {
        Ok(self.runtime.race_coordinator.list_races())
    }

    pub(super) async fn preflight_race_winner(
        &self,
        race_id: &RaceId,
        winner_thread_id: &ThreadId,
    ) -> Result<RaceSnapshot, EngineError> {
        let race = self
            .runtime
            .race_coordinator
            .get_race(race_id)
            .ok_or_else(|| EngineError::NotFound(format!("race {race_id}")))?;
        let idx = find_racer_index(&race, winner_thread_id)?;
        let winner_wt = race.racers[idx]
            .worktree_path
            .as_deref()
            .map(PathBuf::from)
            .ok_or_else(|| {
                EngineError::InvalidParams(format!(
                    "racer {winner_thread_id} has no allocated worktree"
                ))
            })?;

        let delta = self
            .runtime
            .worktree_patch
            .compute_delta_from_base(&winner_wt, race.base_ref.as_deref())
            .await
            .map_err(|e| EngineError::InvalidParams(format!("delta computation failed: {e}")))?;

        let report = self
            .runtime
            .worktree_patch
            .preview_apply_3way(
                Path::new(&race.base_cwd),
                race.base_ref.as_deref(),
                &winner_wt,
            )
            .await
            .map_err(|e| EngineError::InvalidParams(format!("preflight failed: {e}")))?;

        let preflight = map_preflight_status(report.status);
        let updated = self
            .runtime
            .race_coordinator
            .mutate_and_emit(race_id, |live| {
                if live.status.is_terminal() {
                    return false;
                }
                let Some(racer) = live
                    .racers
                    .iter_mut()
                    .find(|r| r.thread_id == *winner_thread_id)
                else {
                    return false;
                };
                racer.files_changed = delta.files_changed;
                racer.insertions = delta.insertions;
                racer.deletions = delta.deletions;
                racer.preflight = Some(preflight);
                true
            })
            .ok_or_else(|| EngineError::NotFound(format!("race {race_id}")))?;
        Ok(updated)
    }

    pub(super) async fn resolve_race_winner(
        &self,
        req: ResolveRaceWinnerRequest,
    ) -> Result<ResolveRaceWinnerResult, EngineError> {
        let _race_guard = self.lock_race(&req.race_id).await?;
        let race = self
            .runtime
            .race_coordinator
            .get_race(&req.race_id)
            .ok_or_else(|| EngineError::NotFound(format!("race {}", req.race_id)))?;

        if race.status == RaceStatus::Resolved {
            return Err(EngineError::InvalidParams(format!(
                "race {} is already resolved",
                req.race_id
            )));
        }
        if req.mode != RaceResolutionMode::Discard && race.status == RaceStatus::Cancelled {
            return Err(EngineError::InvalidParams(format!(
                "race {} is cancelled",
                req.race_id
            )));
        }

        let winner_idx = find_racer_index(&race, &req.winner_thread_id)?;
        let winner_wt = race.racers[winner_idx]
            .worktree_path
            .clone()
            .ok_or_else(|| {
                EngineError::InvalidParams(format!(
                    "racer {} has no allocated worktree",
                    req.winner_thread_id
                ))
            })?;

        match req.mode {
            RaceResolutionMode::Apply => {
                self.resolve_apply(&race, winner_idx, &winner_wt, &req)
                    .await
            }
            RaceResolutionMode::Adopt => {
                self.resolve_adopt(&race, winner_idx, &winner_wt, &req)
                    .await
            }
            RaceResolutionMode::Keep => self.resolve_keep(&race, winner_idx, &req).await,
            RaceResolutionMode::Discard => self.resolve_discard(&race, &req).await,
        }
    }

    pub(super) async fn cancel_race(&self, race_id: &RaceId) -> Result<RaceSnapshot, EngineError> {
        let _race_guard = self.lock_race(race_id).await?;
        let race = self
            .runtime
            .race_coordinator
            .get_race(race_id)
            .ok_or_else(|| EngineError::NotFound(format!("race {race_id}")))?;
        if race.status.is_terminal() {
            return Ok(race);
        }

        let now = now_epoch_ms_i64();
        let mut active_ids = Vec::new();
        let cancelled = self
            .runtime
            .race_coordinator
            .mutate_and_emit(race_id, |live| {
                if live.status.is_terminal() {
                    return false;
                }
                for racer in &mut live.racers {
                    if racer.status.is_active() {
                        active_ids.push(racer.thread_id.0.to_string());
                        racer.status = RacerStatus::Cancelled;
                        racer.live_phase = Some(LiveThreadPhase::Idle);
                        racer.ended_at_ms.get_or_insert(now);
                        racer.elapsed_ms = racer.elapsed_ms.or_else(|| {
                            racer
                                .started_at_ms
                                .map(|s| u64::try_from(now.saturating_sub(s)).unwrap_or(0))
                        });
                    }
                }
                live.status = RaceStatus::Cancelled;
                true
            })
            .ok_or_else(|| EngineError::NotFound(format!("race {race_id}")))?;

        for tid_str in active_ids {
            let _ = self.agent_turn_service.cancel_turn(&tid_str).await;
        }

        Ok(cancelled)
    }

    async fn resolve_apply(
        &self,
        race: &RaceSnapshot,
        winner_idx: usize,
        winner_wt: &str,
        req: &ResolveRaceWinnerRequest,
    ) -> Result<ResolveRaceWinnerResult, EngineError> {
        let base_cwd = PathBuf::from(&race.base_cwd);
        if !req.allow_dirty_target {
            let inspector = Arc::clone(&self.runtime.git_inspector);
            let target_for_check = base_cwd.clone();
            let status = tokio::task::spawn_blocking(move || {
                inspector.inspect_git_status(&target_for_check)
            })
            .await
            .map_err(|e| EngineError::Transport(format!("git inspect task failed: {e}")))?;
            if let Some(st) = status {
                if st.dirty_count > 0 {
                    return Err(EngineError::InvalidParams(format!(
                        "target workspace {} has {} uncommitted change(s); refusing to apply onto dirty target",
                        base_cwd.display(),
                        st.dirty_count
                    )));
                }
            }
        }

        self.cancel_active_racers(&race.id).await;

        let winner_wt_path = PathBuf::from(winner_wt);
        let delta = self
            .runtime
            .worktree_patch
            .compute_delta_from_base(&winner_wt_path, race.base_ref.as_deref())
            .await
            .ok();

        let outcome = self
            .runtime
            .worktree_patch
            .apply_winner_3way(
                &base_cwd,
                race.base_ref.as_deref(),
                &winner_wt_path,
                req.allow_dirty_target,
            )
            .await
            .map_err(|e| EngineError::InvalidParams(e.to_string()))?;

        let now = now_epoch_ms_i64();
        let winner_tid = race.racers[winner_idx].thread_id;
        let winner_label = racer_display_label(&race.racers[winner_idx]);

        let diff_stats = delta
            .filter(|s| s.insertions > 0 || s.deletions > 0)
            .map(|s| (s.insertions, s.deletions));
        let topic = format!("Race winner applied ({winner_label})");
        let summary_text = format!(
            "{} [race {} | slot #{} | mode: apply | base: {}]",
            outcome.summary,
            short_race_id(&race.id),
            race.racers[winner_idx].slot + 1,
            race.base_branch.as_deref().unwrap_or("HEAD")
        );
        self.insert_parent_decision_landmark(
            race.parent_thread_id,
            winner_tid,
            &topic,
            &summary_text,
            diff_stats,
        )
        .await?;

        self.finalize_losers(race, Some(winner_tid), req.prune_losers)
            .await;

        let updated_race = self
            .runtime
            .race_coordinator
            .mutate_and_emit(&race.id, |live| {
                apply_resolution_to_live_race(
                    live,
                    Some(winner_tid),
                    Some(RacerStatus::Applied),
                    RaceResolutionMode::Apply,
                    req.prune_losers,
                    delta,
                    now,
                );
                true
            })
            .ok_or_else(|| EngineError::NotFound(format!("race {}", race.id)))?;

        Ok(ResolveRaceWinnerResult {
            race: updated_race,
            files_changed: outcome.files_changed,
            conflicting_files: outcome.conflicting_files,
            summary: outcome.summary,
        })
    }

    async fn resolve_adopt(
        &self,
        race: &RaceSnapshot,
        winner_idx: usize,
        winner_wt: &str,
        req: &ResolveRaceWinnerRequest,
    ) -> Result<ResolveRaceWinnerResult, EngineError> {
        self.cancel_active_racers(&race.id).await;

        let parent_id_str = race.parent_thread_id.0.to_string();
        self.thread_service
            .set_thread_cwd(&parent_id_str, winner_wt)
            .await?;

        let now = now_epoch_ms_i64();
        let winner_tid = race.racers[winner_idx].thread_id;
        let winner_label = racer_display_label(&race.racers[winner_idx]);
        let latest_race = self.runtime.race_coordinator.get_race(&race.id);
        let winner_snap = latest_race
            .as_ref()
            .and_then(|r| r.racers.iter().find(|r| r.thread_id == winner_tid))
            .unwrap_or(&race.racers[winner_idx]);
        let files_changed = winner_snap.files_changed;
        let diff_stats = (winner_snap.insertions > 0 || winner_snap.deletions > 0)
            .then_some((winner_snap.insertions, winner_snap.deletions));

        let summary = format!(
            "Adopted winner worktree {winner_wt} ({winner_label}, {files_changed} file(s) changed)"
        );
        let topic = format!("Race winner adopted ({winner_label})");
        self.insert_parent_decision_landmark(
            race.parent_thread_id,
            winner_tid,
            &topic,
            &summary,
            diff_stats,
        )
        .await?;

        self.finalize_losers(race, Some(winner_tid), req.prune_losers)
            .await;

        let updated_race = self
            .runtime
            .race_coordinator
            .mutate_and_emit(&race.id, |live| {
                apply_resolution_to_live_race(
                    live,
                    Some(winner_tid),
                    Some(RacerStatus::Adopted),
                    RaceResolutionMode::Adopt,
                    req.prune_losers,
                    None,
                    now,
                );
                true
            })
            .ok_or_else(|| EngineError::NotFound(format!("race {}", race.id)))?;

        Ok(ResolveRaceWinnerResult {
            race: updated_race,
            files_changed,
            conflicting_files: Vec::new(),
            summary,
        })
    }

    async fn resolve_keep(
        &self,
        race: &RaceSnapshot,
        winner_idx: usize,
        req: &ResolveRaceWinnerRequest,
    ) -> Result<ResolveRaceWinnerResult, EngineError> {
        self.cancel_active_racers(&race.id).await;
        let now = now_epoch_ms_i64();
        let winner_tid = race.racers[winner_idx].thread_id;
        let winner_label = racer_display_label(&race.racers[winner_idx]);

        self.finalize_losers(race, Some(winner_tid), req.prune_losers)
            .await;

        let updated_race = self
            .runtime
            .race_coordinator
            .mutate_and_emit(&race.id, |live| {
                apply_resolution_to_live_race(
                    live,
                    Some(winner_tid),
                    Some(RacerStatus::Kept),
                    RaceResolutionMode::Keep,
                    req.prune_losers,
                    None,
                    now,
                );
                true
            })
            .ok_or_else(|| EngineError::NotFound(format!("race {}", race.id)))?;

        let files_changed = updated_race
            .racers
            .iter()
            .find(|r| r.thread_id == winner_tid)
            .map(|r| r.files_changed)
            .unwrap_or(0);

        Ok(ResolveRaceWinnerResult {
            race: updated_race,
            files_changed,
            conflicting_files: Vec::new(),
            summary: format!("Kept race result from {winner_label} without modifying base workspace"),
        })
    }

    async fn resolve_discard(
        &self,
        race: &RaceSnapshot,
        req: &ResolveRaceWinnerRequest,
    ) -> Result<ResolveRaceWinnerResult, EngineError> {
        self.cancel_active_racers(&race.id).await;
        let now = now_epoch_ms_i64();

        self.finalize_losers(race, None, req.prune_losers).await;

        let updated_race = self
            .runtime
            .race_coordinator
            .mutate_and_emit(&race.id, |live| {
                apply_resolution_to_live_race(
                    live,
                    None,
                    None,
                    RaceResolutionMode::Discard,
                    req.prune_losers,
                    None,
                    now,
                );
                true
            })
            .ok_or_else(|| EngineError::NotFound(format!("race {}", race.id)))?;

        Ok(ResolveRaceWinnerResult {
            race: updated_race,
            files_changed: 0,
            conflicting_files: Vec::new(),
            summary: "Discarded race results".to_string(),
        })
    }

    fn validate_and_resolve_specs(
        &self,
        specs: &[RacerSpec],
        parent_provider: Option<&str>,
    ) -> Result<Vec<(RacerSpec, Option<String>)>, EngineError> {
        let mut resolved = Vec::with_capacity(specs.len());
        for spec in specs {
            let requested = spec
                .provider_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    parent_provider
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                });
            let canonical_provider = match requested {
                Some(raw) => Some(
                    self.runtime
                        .driver_registry
                        .require_available_provider(raw)?
                        .id
                        .clone(),
                ),
                None => None,
            };
            resolved.push((spec.clone(), canonical_provider));
        }
        Ok(resolved)
    }

    async fn rollback_partial_race(&self, created: &[(ThreadId, Option<AllocatedWorktree>)]) {
        for (tid, alloc_opt) in created.iter().rev() {
            if let Ok(mut state) = self.runtime.lock() {
                state.pending_thread_config.remove(&tid.0.to_string());
            }
            let _ = self.thread_service.delete_thread(&tid.0.to_string()).await;
            if let Some(alloc) = alloc_opt {
                let workspace = Arc::clone(&self.runtime.workspace);
                let primary = alloc.primary_root.clone();
                let path = alloc.path.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    workspace.remove_worktree(&primary, &path, true, true)
                })
                .await;
            }
        }
    }

    async fn cancel_active_racers(&self, race_id: &RaceId) {
        let active_ids: Vec<String> = self
            .runtime
            .race_coordinator
            .get_race(race_id)
            .map(|live| {
                live.racers
                    .iter()
                    .filter(|r| r.status.is_active())
                    .map(|r| r.thread_id.0.to_string())
                    .collect()
            })
            .unwrap_or_default();
        for tid_str in active_ids {
            let _ = self.agent_turn_service.cancel_turn(&tid_str).await;
        }
    }

    async fn finalize_losers(
        &self,
        race: &RaceSnapshot,
        winner_tid: Option<ThreadId>,
        prune_losers: bool,
    ) {
        if !prune_losers {
            return;
        }
        let targets: Vec<RacerSnapshot> = race
            .racers
            .iter()
            .filter(|r| winner_tid != Some(r.thread_id))
            .cloned()
            .collect();
        for target in targets {
            self.prune_racer(race, &target).await;
        }
    }

    async fn prune_racer(&self, race: &RaceSnapshot, racer: &RacerSnapshot) {
        let tid_str = racer.thread_id.0.to_string();
        let _ = self.agent_turn_service.cancel_turn(&tid_str).await;
        if let Err(err) = self.thread_service.delete_thread(&tid_str).await {
            tracing::debug!(error = %err, thread_id = %tid_str, "failed to delete pruned racer thread");
        }
        if let Some(wt_str) = racer.worktree_path.as_deref() {
            let wt_path = PathBuf::from(wt_str);
            let primary_root = self
                .runtime
                .git_inspector
                .resolve_primary_repo_root(Path::new(&race.base_cwd))
                .unwrap_or_else(|| PathBuf::from(&race.workspace_root));
            let workspace = Arc::clone(&self.runtime.workspace);
            let res = tokio::task::spawn_blocking(move || {
                workspace.remove_worktree(&primary_root, &wt_path, true, true)
            })
            .await;
            if let Ok(Err(err)) = res {
                tracing::debug!(error = %err, worktree = %wt_str, "failed to remove racer worktree");
            }
        }
    }

    async fn insert_parent_decision_landmark(
        &self,
        parent_tid: ThreadId,
        winner_tid: ThreadId,
        topic: &str,
        summary: &str,
        diff_stats: Option<(usize, usize)>,
    ) -> Result<(), EngineError> {
        let parent_id_str = parent_tid.0.to_string();
        let _turn_guard = self.runtime.acquire_thread_turn_lock(&parent_id_str).await?;

        let target_cmd_tx = {
            let state = self.runtime.lock()?;
            state
                .active_acp_sessions
                .get(&parent_id_str)
                .map(|s| s.cmd_tx.clone())
        };
        if let Some(cmd_tx) = target_cmd_tx {
            let (reply_tx, reply_rx) = oneshot::channel();
            if cmd_tx
                .send(SessionListenerCmd::PrepareSolicited { reply_tx })
                .is_ok()
            {
                let _ = reply_rx.await;
            }
        }

        let fresh_parent = self
            .runtime
            .storage
            .get_thread(&parent_tid)
            .map_err(storage_err)?
            .ok_or_else(|| EngineError::NotFound(format!("parent thread {parent_id_str}")))?;
        let landmark = DecisionLandmark::new(winner_tid, topic, summary);
        let landmark_node = landmark
            .to_conversation_node_with_diff_stats(Some(fresh_parent.active_leaf_id), diff_stats);
        self.runtime
            .storage
            .insert_node(&landmark_node)
            .map_err(storage_err)?;
        self.runtime
            .storage
            .update_thread_leaf(&fresh_parent.id, &landmark_node.id)
            .map_err(storage_err)?;

        let active_cmd_tx = {
            let mut state = self.runtime.lock()?;
            state.last_node = Some(landmark_node.id);
            state
                .active_acp_sessions
                .get_mut(&parent_id_str)
                .map(|entry| {
                    entry.pending_landmarks.push(landmark_node.content.clone());
                    entry.cmd_tx.clone()
                })
        };
        if let Some(cmd_tx) = active_cmd_tx {
            let _ = cmd_tx.send(SessionListenerCmd::SyncLeaf(landmark_node.id));
        }

        Ok(())
    }
}

fn find_racer_index(race: &RaceSnapshot, thread_id: &ThreadId) -> Result<usize, EngineError> {
    race.racers
        .iter()
        .position(|r| &r.thread_id == thread_id)
        .ok_or_else(|| {
            EngineError::NotFound(format!(
                "racer thread {} in race {}",
                thread_id, race.id
            ))
        })
}

fn map_preflight_status(status: ApplyPreflightStatus) -> RaceApplyPreflight {
    match status {
        ApplyPreflightStatus::Clean => RaceApplyPreflight::Clean,
        ApplyPreflightStatus::Conflicts(files) => RaceApplyPreflight::Conflicts { files },
        ApplyPreflightStatus::DirtyTarget { dirty_files } => {
            RaceApplyPreflight::DirtyTarget { dirty_files }
        }
        ApplyPreflightStatus::Unsupported(reason) => RaceApplyPreflight::Unsupported { reason },
    }
}

fn racer_display_label(racer: &RacerSnapshot) -> String {
    racer
        .label
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            racer
                .provider_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("slot #{}", racer.slot + 1))
}

fn apply_resolution_to_live_race(
    live: &mut RaceSnapshot,
    winner_tid: Option<ThreadId>,
    winner_status: Option<RacerStatus>,
    mode: RaceResolutionMode,
    prune_losers: bool,
    winner_delta: Option<WorktreeDeltaStats>,
    now: i64,
) {
    if let (Some(wtid), Some(wstatus)) = (winner_tid, winner_status) {
        if let Some(winner) = live.racers.iter_mut().find(|r| r.thread_id == wtid) {
            if let Some(stats) = winner_delta {
                winner.files_changed = stats.files_changed;
                winner.insertions = stats.insertions;
                winner.deletions = stats.deletions;
            }
            winner.status = wstatus;
            winner.live_phase = Some(LiveThreadPhase::Idle);
            winner.ended_at_ms.get_or_insert(now);
        }
        if prune_losers {
            for racer in &mut live.racers {
                if racer.thread_id != wtid {
                    racer.status = RacerStatus::Discarded;
                    racer.live_phase = Some(LiveThreadPhase::Idle);
                    racer.ended_at_ms.get_or_insert(now);
                }
            }
        } else {
            mark_non_winner_racers_kept(live, wtid, now);
        }
    } else {
        for racer in &mut live.racers {
            racer.status = RacerStatus::Discarded;
            racer.live_phase = Some(LiveThreadPhase::Idle);
            racer.ended_at_ms.get_or_insert(now);
        }
    }
    live.status = RaceStatus::Resolved;
    live.winner_thread_id = winner_tid;
    live.resolution_mode = Some(mode);
    live.resolved_at_ms = Some(now);
}

fn mark_non_winner_racers_kept(race: &mut RaceSnapshot, winner_tid: ThreadId, now: i64) {
    for racer in &mut race.racers {
        if racer.thread_id != winner_tid {
            if !matches!(racer.status, RacerStatus::Failed | RacerStatus::Cancelled) {
                racer.status = RacerStatus::Kept;
            }
            racer.live_phase = Some(LiveThreadPhase::Idle);
            racer.ended_at_ms.get_or_insert(now);
        }
    }
}

fn short_race_id(race_id: &RaceId) -> String {
    let raw = race_id.0.to_string();
    raw[..8.min(raw.len())].to_string()
}

fn now_epoch_ms_i64() -> i64 {
    i64::try_from(now_epoch_ms()).unwrap_or(i64::MAX)
}
