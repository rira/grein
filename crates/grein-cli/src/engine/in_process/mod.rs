use std::collections::{HashMap, HashSet, VecDeque};
#[cfg(test)]
use std::path::Path;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use grein_acp::{AgentDriverFactory, PermissionPolicyPort, StdioAgentDriverFactory};
use grein_core::model::{AuthorRole, ConversationNode, NodeId, ThreadId};
use grein_core::port::dto::{EngineStreamEvent, ExecutionSpan};
use grein_core::port::outbound::{PreferenceRepository, SessionRepository};
use grein_core::profiles::DEFAULT_PROFILE_NAME;
#[cfg(test)]
use grein_core::storage::sqlite::SqliteStorage;
#[cfg(test)]
use grein_workspace::driver::ShadowCopyIsolator;
use grein_workspace::driver::{
    GitCliInspector, GitWorktreeDriver, PtyShellExecutor, UnixPtySpawner,
};
use grein_workspace::port::{
    GitInspectorPort, PtySpawnerPort, ShellExecutorPort, TerminalPtyHandle, WorkspaceIsolationPort,
    WorkspaceSnapshotPort, WorktreePatchPort,
};
#[cfg(test)]
use grein_workspace::RoutingWorkspaceIsolator;
use tokio::sync::{mpsc, OwnedMutexGuard};

use super::ports::{
    AgentIsolationPort, EngineEventPort, IsolationBackendKey, PolicyResolverPort,
    WorkspaceRoutingFactory,
};
use super::types::{
    now_epoch_ms, parse_typed_id, storage_err, AcpBackendConfig, EngineError,
    RegisteredAgentProvider, UNSOLICITED_QUIET_TIMEOUT,
};
use crate::skills_discovery::AgentCommandDiscoveryPort;
use crate::subagent_watch::{
    retention::{Layer1SubagentStore, DEFAULT_DONE_RETENTION_TTL, DEFAULT_STALE_RETENTION_TTL},
    SubagentObserverPort, SubagentWatcher, DEFAULT_STALE_QUIET_THRESHOLD,
};

mod acp_session;
mod agent_config;
mod agent_session_service;
mod agent_turn_helpers;
mod agent_turn_service;
mod claude_chrome;
mod diff_stat_refresh;
mod event_bus;
mod grein_mcp_inject;
mod listener;
mod listener_meta;
mod listener_tools;
mod listener_unsolicited;
mod ports_impl;
mod profile_delete;
mod profile_helpers;
mod profile_service;
mod profile_spawn;
mod providers;
mod pty_notifier;
mod pty_service;
mod quota_service;
mod race_coordinator;
mod race_service;
mod registries;
mod review_inbox_service;
mod session_replay;
mod shell_service;
mod side_question_service;
mod snapshot_helpers;
mod snapshot_service;
mod span_collector;
mod subagent_ops;
mod task_tracker;
#[cfg(test)]
mod tests_acp_resume_timeout;
#[cfg(test)]
mod tests_bugscan_cli;
#[cfg(test)]
mod tests_crash_recovery;
#[cfg(test)]
mod tests_hang_hardening;
#[cfg(test)]
mod tests_hang_hardening_part2;
#[cfg(test)]
mod tests_hang_remediation;
#[cfg(test)]
mod tests_hang_remediation_part2;
#[cfg(test)]
mod tests_hang_remediation_part3;
#[cfg(test)]
mod tests_listener;
#[cfg(test)]
mod tests_listener_ctx_policy;
#[cfg(test)]
mod tests_listener_part2;
#[cfg(test)]
mod tests_listener_part3;
#[cfg(test)]
mod tests_permission_and_listener_fixes;
#[cfg(test)]
mod tests_phase_cancel;
#[cfg(test)]
mod tests_pty;
#[cfg(test)]
mod tests_quota;
#[cfg(test)]
mod tests_side_question;
#[cfg(test)]
mod tests_span_collector;
#[cfg(test)]
mod tests_startup_cancel_fixes;
#[cfg(test)]
mod tests_startup_cancel_fixes_part2;
#[cfg(test)]
mod tests_subagent_guards;
#[cfg(test)]
mod tests_subagent_guards_part2;
#[cfg(test)]
mod tests_subagent_lifecycle;
#[cfg(test)]
mod tests_workspace_roots;
#[cfg(test)]
mod tests_worktree;
mod thread_metadata;
mod thread_ops;
mod thread_service;
mod turn_queue;
mod turn_queue_helpers;
mod workspace_roots;
mod worktree_service;

use agent_session_service::AgentSessionService;
use agent_turn_service::AgentTurnService;
use diff_stat_refresh::DiffStatRefreshHost;
use event_bus::EventBus;
use profile_service::ProfileService;
pub(crate) use profile_spawn::{profile_policy_patch, DefaultPolicyResolver};
use pty_service::PtyTerminalService;
use quota_service::QuotaService;
use race_coordinator::RaceCoordinatorHost;
use race_service::RaceService;
use registries::{
    DriverRegistry, InFlightTurnRegistry, StartupCancelGuard, StartupCancelRegistry,
    ThreadLockRegistry,
};
use review_inbox_service::ReviewInboxService;
use shell_service::ShellService;
use side_question_service::SideQuestionService;
use snapshot_service::SnapshotService;
use span_collector::SpanCollectorHost;
use thread_service::ThreadService;
use turn_queue::TurnQueueRegistry;
use worktree_service::WorktreeService;

use registries::{
    ActiveAcpSession, ActiveSessionHandle, ConfigTarget, DriverCapabilities, DriverSlot,
    EngineState, PendingPermissionRecord, ProfilePolicyGateMap, SessionListenerCmd, SubagentOrigin,
    TrackedLayer1Subagent,
};

pub struct EngineDependencies {
    pub storage: Arc<dyn SessionRepository>,
    pub agent_factory: Arc<dyn AgentDriverFactory>,
    pub policy: Option<Arc<dyn PermissionPolicyPort>>,
    pub pty_spawner: Arc<dyn PtySpawnerPort>,
    pub workspace: Arc<dyn WorkspaceIsolationPort>,
    pub worktree_patch: Option<Arc<dyn WorktreePatchPort>>,
    pub worktree_snapshot: Option<Arc<dyn WorkspaceSnapshotPort>>,
    pub workspace_routing_factory: Option<WorkspaceRoutingFactory>,
    pub git_inspector: Arc<dyn GitInspectorPort>,
    pub shell: Arc<dyn ShellExecutorPort>,
    pub subagent_observer: Arc<dyn SubagentObserverPort>,
    pub cwd: PathBuf,
    pub acp_config: Option<AcpBackendConfig>,
    pub providers: Vec<RegisteredAgentProvider>,
    pub prefs: Option<Arc<dyn PreferenceRepository>>,
    pub isolation_backends: HashMap<IsolationBackendKey, Arc<dyn AgentIsolationPort>>,
    pub policy_resolver: Arc<dyn PolicyResolverPort>,
    pub profile_name: Option<String>,
    pub worktrees_base_dir: Option<PathBuf>,
    pub shadow_base_dir: Option<PathBuf>,
    pub snapshots_base_dir: Option<PathBuf>,
    pub command_discovery: Option<Arc<dyn AgentCommandDiscoveryPort>>,
    pub session_rpc_timeout: Option<Duration>,
    pub grein_bin_override: Option<PathBuf>,
}

impl EngineDependencies {
    pub fn for_storage(
        storage: Arc<dyn SessionRepository>,
        cwd: PathBuf,
        acp_config: Option<AcpBackendConfig>,
    ) -> Self {
        let brain_root = SubagentWatcher::default_brain_root()
            .unwrap_or_else(|| grein_core::paths::state_base_dir().join("brain_missing"));
        Self {
            storage,
            agent_factory: Arc::new(StdioAgentDriverFactory::new()),
            policy: None,
            pty_spawner: Arc::new(UnixPtySpawner::new()),
            workspace: Arc::new(GitWorktreeDriver::new()),
            worktree_patch: None,
            worktree_snapshot: None,
            #[cfg(test)]
            workspace_routing_factory: Some(test_workspace_routing_factory()),
            #[cfg(not(test))]
            workspace_routing_factory: None,
            git_inspector: Arc::new(GitCliInspector::new()),
            shell: Arc::new(PtyShellExecutor::new()),
            subagent_observer: SubagentWatcher::unattached(brain_root),
            cwd,
            acp_config,
            providers: Vec::new(),
            prefs: None,
            isolation_backends: HashMap::new(),
            policy_resolver: Arc::new(profile_spawn::DefaultPolicyResolver),
            profile_name: None,
            worktrees_base_dir: None,
            shadow_base_dir: None,
            snapshots_base_dir: None,
            command_discovery: None,
            session_rpc_timeout: None,
            grein_bin_override: None,
        }
    }

    #[cfg(test)]
    pub fn set_isolated_workspace_bases(&mut self, worktrees_base: PathBuf, shadow_base: PathBuf) {
        self.worktrees_base_dir = Some(worktrees_base.clone());
        self.shadow_base_dir = Some(shadow_base.clone());
        self.snapshots_base_dir = Some(shadow_base.with_file_name("snapshots"));
        self.workspace = Arc::new(RoutingWorkspaceIsolator::with_drivers(
            Arc::new(GitWorktreeDriver::with_worktrees_base(worktrees_base)),
            Arc::new(ShadowCopyIsolator::with_shadow_base(shadow_base)),
        ));
    }
}

#[cfg(test)]
fn test_workspace_routing_factory() -> WorkspaceRoutingFactory {
    Arc::new(|worktrees_base_dir, shadow_base_dir, snapshots_base_dir| {
        let git_patch = match worktrees_base_dir {
            Some(base) => Arc::new(GitWorktreeDriver::with_worktrees_base(base)),
            None => Arc::new(GitWorktreeDriver::new()),
        };
        let shadow_patch = match shadow_base_dir.as_ref() {
            Some(base) => Arc::new(ShadowCopyIsolator::with_shadow_base(base.clone())),
            None => Arc::new(ShadowCopyIsolator::new()),
        };
        let effective_snapshots_base = snapshots_base_dir
            .or_else(|| shadow_base_dir.map(|sb| sb.with_file_name("snapshots")))
            .unwrap_or_else(grein_core::paths::snapshots_base_dir);
        let routing = Arc::new(
            RoutingWorkspaceIsolator::with_drivers(git_patch, shadow_patch)
                .with_snapshots_base_dir(effective_snapshots_base),
        );
        (
            Arc::clone(&routing) as Arc<dyn WorktreePatchPort>,
            routing as Arc<dyn WorkspaceSnapshotPort>,
        )
    })
}

pub(in crate::engine) struct EngineRuntime {
    pub(in crate::engine) storage: Arc<dyn SessionRepository>,
    pub(super) policy: Option<Arc<dyn PermissionPolicyPort>>,
    pub(super) pty_spawner: Arc<dyn PtySpawnerPort>,
    pub(super) workspace: Arc<dyn WorkspaceIsolationPort>,
    pub(super) git_inspector: Arc<dyn GitInspectorPort>,
    pub(super) shell: Arc<dyn ShellExecutorPort>,
    pub(super) subagent_observer: Arc<dyn SubagentObserverPort>,
    pub(super) cwd: PathBuf,
    pub(super) worktrees_base_dir: Option<PathBuf>,
    pub(super) shadow_base_dir: Option<PathBuf>,
    pub(super) started_at: String,
    pub(super) state_dir: Mutex<PathBuf>,
    pub(super) daemon_socket_path: Mutex<Option<PathBuf>>,
    pub(super) grein_bin_override: Option<PathBuf>,
    pub(super) allow_legacy_migration: AtomicBool,
    pub(super) session_rpc_timeout: Duration,
    pub(in crate::engine::in_process) driver_registry: DriverRegistry,
    pub(in crate::engine::in_process) prefs: Option<Arc<dyn PreferenceRepository>>,
    pub(in crate::engine::in_process) policy_resolver: Arc<dyn PolicyResolverPort>,
    pub(in crate::engine::in_process) state: Mutex<EngineState>,
    pub(in crate::engine::in_process) thread_locks: ThreadLockRegistry,
    pub(in crate::engine::in_process) startup_cancels: StartupCancelRegistry,
    pub(in crate::engine::in_process) options_preempts: StartupCancelRegistry,
    pub(in crate::engine::in_process) in_flight_turns: InFlightTurnRegistry,
    pub(in crate::engine::in_process) turn_queues: TurnQueueRegistry,
    pub(in crate::engine::in_process) event_bus: Arc<EventBus>,
    pub(super) span_collector: Arc<SpanCollectorHost>,
    pub(super) diff_stat_refresh: Arc<DiffStatRefreshHost>,
    pub(super) worktree_patch: Arc<dyn WorktreePatchPort>,
    pub(super) worktree_snapshot: Arc<dyn WorkspaceSnapshotPort>,
    pub(super) snapshot_dedup: Mutex<VecDeque<(String, String)>>,
    pub(super) race_coordinator: Arc<RaceCoordinatorHost>,
    pub(super) next_perm_seq: AtomicU64,
    pub(super) unsolicited_quiet_timeout: Mutex<Duration>,
    pub(super) subagent_stale_quiet_threshold: Mutex<Duration>,
    pub(super) subagent_ttls: Mutex<(Duration, Duration)>,
    pub(super) subagent_sweep_guard: Mutex<Option<subagent_ops::SweepTaskGuard>>,
    pub(super) layer1_subagents: Mutex<Layer1SubagentStore>,
    pub(super) repo_remote_cache: Mutex<HashMap<PathBuf, Option<String>>>,
    pub(super) worktree_root_cache: Mutex<HashMap<PathBuf, (Instant, PathBuf)>>,
    pub(super) active_pty_sessions: Arc<Mutex<HashMap<String, Arc<dyn TerminalPtyHandle>>>>,
    pub(in crate::engine) pending_pty_sizes: Arc<Mutex<HashMap<String, (u16, u16)>>>,
    pub(super) pty_exited_threads: Mutex<HashSet<String>>,
    pub(super) pty_cwd_track: Mutex<HashMap<String, pty_notifier::PtyCwdTrackState>>,
    pub(super) pty_notify_tx: mpsc::UnboundedSender<String>,
    pub(super) pty_notify_rx: Mutex<Option<mpsc::UnboundedReceiver<String>>>,
    pub(super) pty_notifier_handle: Mutex<Option<tokio::task::JoinHandle<()>>>,
    pub(super) profile_policy_gates: Mutex<ProfilePolicyGateMap>,
    pub(super) policy_mode: Mutex<String>,
    pub(super) startup_profile_name: Mutex<Option<String>>,
    pub(in crate::engine::in_process) command_discovery:
        Mutex<Option<Arc<dyn AgentCommandDiscoveryPort>>>,
}

impl EngineRuntime {
    pub(super) fn emit_tui(&self, event: EngineStreamEvent) {
        self.in_flight_turns.touch_activity_for_event(&event);
        self.event_bus.emit(event);
    }

    pub(in crate::engine::in_process) fn lock(
        &self,
    ) -> Result<std::sync::MutexGuard<'_, EngineState>, EngineError> {
        self.state
            .lock()
            .map_err(|_| EngineError::Storage("engine state poisoned".to_string()))
    }

    pub(super) fn has_pending_permission_for(&self, thread_id: &str) -> bool {
        self.lock()
            .map(|state| {
                state
                    .pending_permissions
                    .values()
                    .any(|p| p.thread_id == thread_id)
            })
            .unwrap_or(false)
    }

    pub(super) async fn acquire_thread_turn_lock(
        &self,
        thread_id: &str,
    ) -> Result<OwnedMutexGuard<()>, EngineError> {
        self.thread_locks.acquire(thread_id).await
    }

    pub(super) fn clear_thread_from_all_observers(&self, thread_id: &str) {
        self.driver_registry
            .clear_thread_from_all_observers(thread_id, &*self.subagent_observer);
        self.clear_layer1_thread(thread_id);
    }

    pub(super) fn state_dir(&self) -> PathBuf {
        self.state_dir
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|p| p.into_inner().clone())
    }

    pub(super) fn effective_worktrees_base(&self) -> PathBuf {
        self.worktrees_base_dir
            .clone()
            .unwrap_or_else(grein_core::paths::worktrees_base_dir)
    }

    pub(super) fn effective_shadow_base(&self) -> PathBuf {
        self.shadow_base_dir
            .clone()
            .unwrap_or_else(grein_core::paths::shadow_base_dir)
    }

    pub(super) fn quiet_timeout(&self) -> Duration {
        *self
            .unsolicited_quiet_timeout
            .lock()
            .unwrap_or_else(|p| p.into_inner())
    }

    pub(super) fn mark_thread_error(&self, tid: ThreadId, thread_id: &str, message: &str) {
        if self.storage.get_thread(&tid).ok().flatten().is_none() {
            return;
        }
        let _ = self
            .storage
            .update_thread_status(&tid, grein_core::model::ThreadStatus::Error);
        self.emit_tui(EngineStreamEvent::ThreadStatusChanged {
            thread_id: thread_id.to_string(),
            status: "error".to_string(),
        });
        self.emit_tui(EngineStreamEvent::ThreadError {
            thread_id: thread_id.to_string(),
            message: message.to_string(),
        });
    }

    pub(super) fn persist_node_and_advance_leaf(
        &self,
        tid: ThreadId,
        parent_leaf: NodeId,
        role: AuthorRole,
        content: String,
    ) -> Result<NodeId, EngineError> {
        let node_id = NodeId::new();
        let node = ConversationNode::new(node_id, Some(parent_leaf), role, content);
        self.storage.insert_node(&node).map_err(storage_err)?;
        self.storage
            .update_thread_leaf(&tid, &node_id)
            .map_err(storage_err)?;
        if let Ok(mut state) = self.state.lock() {
            state.last_node = Some(node_id);
        }
        Ok(node_id)
    }

    pub(super) fn persist_assistant_node(
        &self,
        tid: ThreadId,
        parent_leaf: NodeId,
        content: String,
    ) -> Result<NodeId, EngineError> {
        self.persist_node_and_advance_leaf(tid, parent_leaf, AuthorRole::Assistant, content)
    }

    pub(super) fn command_discovery(&self) -> Option<Arc<dyn AgentCommandDiscoveryPort>> {
        self.command_discovery
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|p| p.into_inner().clone())
    }

    pub(super) async fn discover_local_commands(
        &self,
        provider_hint: Option<String>,
        workspace_cwd: Option<PathBuf>,
    ) -> Vec<grein_core::port::dto::AgentSlashCommand> {
        let Some(discovery) = self.command_discovery() else {
            return Vec::new();
        };
        tokio::task::spawn_blocking(move || {
            discovery.discover_commands(provider_hint.as_deref(), workspace_cwd.as_deref())
        })
        .await
        .unwrap_or_default()
    }

    pub(super) async fn invalidate_wedged_session(
        &self,
        thread_id: &str,
        session_id: &str,
        driver_gen: u64,
    ) {
        let removed = if let Ok(mut state) = self.lock() {
            let matches = state
                .active_acp_sessions
                .get(thread_id)
                .is_some_and(|s| s.session_id == session_id && s.driver_gen == driver_gen);
            let entry = if matches {
                state.active_acp_sessions.remove(thread_id).map(|s| {
                    (
                        s.session_id.clone(),
                        s.driver_gen,
                        s.provider_id.clone(),
                        s.driver_scope_key.clone(),
                    )
                })
            } else {
                None
            };
            Self::prune_pending_permissions_locked(&mut state, Some(thread_id), Some(session_id));
            entry
        } else {
            None
        };
        if let Some((sid, dgen, provider_id, scope_key)) = removed {
            if let Some(tid) = parse_typed_id::<ThreadId>(thread_id) {
                if self
                    .storage
                    .get_thread(&tid)
                    .ok()
                    .flatten()
                    .and_then(|t| t.acp_session_id)
                    .as_deref()
                    == Some(sid.as_str())
                {
                    if let Err(err) = self.storage.update_thread_acp_session_id(&tid, None) {
                        tracing::warn!(
                            thread_id,
                            session_id = %sid,
                            error = %err,
                            "failed to clear stale acp_session_id for wedged session"
                        );
                    }
                }
            }
            if let Some(provider) = self.driver_registry.get(&provider_id) {
                let (outcome, driver_opt) = provider
                    .close_session_if_running(&scope_key, &sid, dgen)
                    .await;
                match (outcome, driver_opt) {
                    (providers::CloseSessionOutcome::DriverDead, Some(driver)) => {
                        let evicted = provider
                            .invalidate_driver_if_dead(&scope_key, &driver, dgen, &self.state)
                            .await;
                        for ev_tid in evicted {
                            self.reconcile_parent_idle(&ev_tid, true);
                        }
                    }
                    (providers::CloseSessionOutcome::TimedOut, Some(driver)) => {
                        let has_siblings = self
                            .lock()
                            .map(|state| {
                                state.active_acp_sessions.values().any(|s| {
                                    s.provider_id == provider_id
                                        && s.driver_scope_key == scope_key
                                        && s.driver_gen == dgen
                                })
                            })
                            .unwrap_or(true);
                        if !has_siblings {
                            let evicted = provider
                                .force_invalidate_driver(&scope_key, &driver, dgen, &self.state)
                                .await;
                            for ev_tid in evicted {
                                self.reconcile_parent_idle(&ev_tid, true);
                            }
                        } else {
                            tracing::warn!(
                                thread_id,
                                session_id = %sid,
                                provider_id = %provider_id,
                                driver_gen = dgen,
                                "close_session timed out for wedged session; keeping shared driver alive for sibling sessions"
                            );
                        }
                    }
                    _ => {}
                }
            }
        }
        self.reconcile_parent_idle(thread_id, true);
    }
}

/// Engine backed by constructor-injected hexagonal outbound ports.
pub struct InProcessEngine {
    pub(in crate::engine) runtime: Arc<EngineRuntime>,
    thread_service: ThreadService,
    profile_service: ProfileService,
    agent_turn_service: AgentTurnService,
    agent_session_service: AgentSessionService,
    pty_service: PtyTerminalService,
    worktree_service: WorktreeService,
    shell_service: ShellService,
    side_question_service: SideQuestionService,
    quota_service: QuotaService,
    race_service: RaceService,
    snapshot_service: SnapshotService,
    review_inbox_service: ReviewInboxService,
}

impl Drop for InProcessEngine {
    fn drop(&mut self) {
        self.runtime.stop_subagent_sweep();
        self.runtime.race_coordinator.shutdown();
        self.runtime.diff_stat_refresh.shutdown();
        self.runtime.turn_queues.abort_all_workers();
        if let Ok(mut state) = self.runtime.state.lock() {
            state.active_acp_sessions.clear();
        }
        if let Err(err) = self.runtime.storage.reset_inflight_thread_statuses() {
            tracing::warn!(
                error = %err,
                "failed to reset in-flight thread statuses during shutdown"
            );
        }
        let now_ms = i64::try_from(now_epoch_ms()).unwrap_or(i64::MAX);
        if let Err(err) = self.runtime.storage.reconcile_running_races(now_ms) {
            tracing::warn!(
                error = %err,
                "failed to reconcile running races during shutdown"
            );
        }
        if let Ok(mut handle) = self.runtime.pty_notifier_handle.lock() {
            if let Some(h) = handle.take() {
                h.abort();
            }
        }
        let sessions: Vec<Arc<dyn TerminalPtyHandle>> = self
            .runtime
            .active_pty_sessions
            .lock()
            .map(|mut map| map.drain().map(|(_, s)| s).collect())
            .unwrap_or_default();
        drop(sessions);
        self.runtime
            .driver_registry
            .shutdown_all_observers(&*self.runtime.subagent_observer);
        self.runtime.driver_registry.shutdown_all_drivers_on_drop();
        self.runtime.teardown_all_pod_scopes();
    }
}

impl InProcessEngine {
    pub fn with_dependencies(mut deps: EngineDependencies) -> Result<Self, EngineError> {
        let default_profile = deps
            .profile_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| deps.prefs.as_ref().and_then(|p| p.default_profile().ok()))
            .unwrap_or_else(|| DEFAULT_PROFILE_NAME.to_string());
        deps.storage
            .migrate_legacy_root_threads_to_profile_roots(&default_profile)
            .map_err(storage_err)?;

        let reset_threads = deps
            .storage
            .reset_inflight_thread_statuses()
            .map_err(storage_err)?;
        let now_ms = i64::try_from(now_epoch_ms()).unwrap_or(i64::MAX);
        let reconciled_races = deps
            .storage
            .reconcile_running_races(now_ms)
            .map_err(storage_err)?;
        if reset_threads > 0 || reconciled_races > 0 {
            tracing::warn!(
                reset_threads,
                reconciled_races,
                "reconciled stale in-flight thread or race state from previous process"
            );
        }

        let nodes = deps.storage.list_nodes().map_err(storage_err)?;
        let threads = deps.storage.list_threads().map_err(storage_err)?;
        let last_node = threads
            .first()
            .map(|t| t.active_leaf_id)
            .or_else(|| nodes.last().map(|n| n.id));

        let event_bus = Arc::new(EventBus::new());
        let span_collector = Arc::new(SpanCollectorHost::new(
            Arc::clone(&deps.storage),
            event_bus.raw_emitter_callback(),
        ));
        let tap_collector = Arc::clone(&span_collector);
        event_bus.set_tap(Arc::new(move |ev| {
            tap_collector.on_stream_event(ev);
        }));
        let diff_stat_refresh = Arc::new(DiffStatRefreshHost::new(
            Arc::clone(&deps.storage),
            Arc::clone(&deps.git_inspector),
            deps.cwd.clone(),
            event_bus.raw_emitter_callback(),
        ));
        let tap_diff_stat = Arc::clone(&diff_stat_refresh);
        event_bus.add_tap(Arc::new(move |ev| {
            tap_diff_stat.on_stream_event(ev);
        }));
        let (worktree_patch, worktree_snapshot) = match (
            deps.worktree_patch.take(),
            deps.worktree_snapshot.take(),
        ) {
            (Some(patch), Some(snapshot)) => (patch, snapshot),
            (patch_opt, snapshot_opt) => {
                let factory = deps.workspace_routing_factory.as_ref().ok_or_else(|| {
                        EngineError::Storage(
                            "missing worktree_patch/worktree_snapshot ports and workspace_routing_factory"
                                .to_string(),
                        )
                    })?;
                let (default_patch, default_snapshot) = factory(
                    deps.worktrees_base_dir.clone(),
                    deps.shadow_base_dir.clone(),
                    deps.snapshots_base_dir.clone(),
                );
                (
                    patch_opt.unwrap_or(default_patch),
                    snapshot_opt.unwrap_or(default_snapshot),
                )
            }
        };
        let race_coordinator = Arc::new(RaceCoordinatorHost::new(
            Arc::clone(&deps.storage),
            Arc::clone(&worktree_patch),
            event_bus.raw_emitter_callback(),
        ));
        let tap_race = Arc::clone(&race_coordinator);
        event_bus.add_tap(Arc::new(move |ev| {
            tap_race.on_stream_event(ev);
        }));
        let driver_registry = DriverRegistry::from_deps(&deps, &event_bus);
        let default_state_dir = crate::daemon::resolve_state_dir(&deps.cwd);
        let started_at = workspace_roots::format_utc_timestamp_now();
        let (pty_notify_tx, pty_notify_rx) = mpsc::unbounded_channel();
        let policy_mode = deps
            .prefs
            .as_ref()
            .and_then(|p| p.tool_approval_policy().ok())
            .unwrap_or_else(|| "safe".to_string());

        let runtime = Arc::new(EngineRuntime {
            storage: deps.storage,
            policy: deps.policy,
            pty_spawner: deps.pty_spawner,
            workspace: deps.workspace,
            git_inspector: deps.git_inspector,
            shell: deps.shell,
            subagent_observer: deps.subagent_observer,
            cwd: deps.cwd,
            worktrees_base_dir: deps.worktrees_base_dir,
            shadow_base_dir: deps.shadow_base_dir,
            started_at,
            state_dir: Mutex::new(default_state_dir),
            daemon_socket_path: Mutex::new(None),
            grein_bin_override: deps.grein_bin_override,
            allow_legacy_migration: AtomicBool::new(false),
            session_rpc_timeout: deps
                .session_rpc_timeout
                .unwrap_or(providers::ACP_SESSION_RPC_TIMEOUT),
            driver_registry,
            prefs: deps.prefs,
            policy_resolver: deps.policy_resolver,
            state: Mutex::new(EngineState {
                last_node,
                ..Default::default()
            }),
            thread_locks: ThreadLockRegistry::default(),
            startup_cancels: StartupCancelRegistry::default(),
            options_preempts: StartupCancelRegistry::default(),
            in_flight_turns: InFlightTurnRegistry::default(),
            turn_queues: TurnQueueRegistry::default(),
            event_bus,
            span_collector,
            diff_stat_refresh,
            worktree_patch,
            worktree_snapshot,
            snapshot_dedup: Mutex::new(VecDeque::new()),
            race_coordinator,
            next_perm_seq: AtomicU64::new(1),
            unsolicited_quiet_timeout: Mutex::new(UNSOLICITED_QUIET_TIMEOUT),
            subagent_stale_quiet_threshold: Mutex::new(DEFAULT_STALE_QUIET_THRESHOLD),
            subagent_ttls: Mutex::new((DEFAULT_DONE_RETENTION_TTL, DEFAULT_STALE_RETENTION_TTL)),
            subagent_sweep_guard: Mutex::new(None),
            layer1_subagents: Mutex::new(Layer1SubagentStore::default()),
            repo_remote_cache: Mutex::new(HashMap::new()),
            worktree_root_cache: Mutex::new(HashMap::new()),
            active_pty_sessions: Arc::new(Mutex::new(HashMap::new())),
            pending_pty_sizes: Arc::new(Mutex::new(HashMap::new())),
            pty_exited_threads: Mutex::new(HashSet::new()),
            pty_cwd_track: Mutex::new(HashMap::new()),
            pty_notify_tx,
            pty_notify_rx: Mutex::new(Some(pty_notify_rx)),
            pty_notifier_handle: Mutex::new(None),
            profile_policy_gates: Mutex::new(HashMap::new()),
            policy_mode: Mutex::new(policy_mode),
            startup_profile_name: Mutex::new(deps.profile_name),
            command_discovery: Mutex::new(deps.command_discovery),
        });

        let profile_service = ProfileService::new(Arc::clone(&runtime));
        let thread_service = ThreadService::new(Arc::clone(&runtime), profile_service.clone());
        let agent_turn_service =
            AgentTurnService::new(Arc::clone(&runtime), profile_service.clone());
        let agent_session_service = AgentSessionService::new(Arc::clone(&runtime));
        let pty_service = PtyTerminalService::new(Arc::clone(&runtime));
        let worktree_service = WorktreeService::new(Arc::clone(&runtime));
        let shell_service = ShellService::new(Arc::clone(&runtime));
        let side_question_service = SideQuestionService::new(Arc::clone(&runtime));
        let quota_service = QuotaService::new(Arc::clone(&runtime));
        let race_service = RaceService::new(
            Arc::clone(&runtime),
            thread_service.clone(),
            agent_turn_service.clone(),
        );
        let snapshot_service = SnapshotService::new(Arc::clone(&runtime));
        let review_inbox_service = ReviewInboxService::new(Arc::clone(&runtime));
        runtime.start_subagent_sweep();

        Ok(Self {
            runtime,
            thread_service,
            profile_service,
            agent_turn_service,
            agent_session_service,
            pty_service,
            worktree_service,
            shell_service,
            side_question_service,
            quota_service,
            race_service,
            snapshot_service,
            review_inbox_service,
        })
    }

    #[cfg(test)]
    pub fn open(db_path: &Path) -> Result<Self, EngineError> {
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let acp_config = AcpBackendConfig::discover_default(cwd.clone());
        Self::open_with_config(db_path, cwd, acp_config)
    }

    #[cfg(test)]
    pub fn open_with_config(
        db_path: &Path,
        cwd: PathBuf,
        acp_config: Option<AcpBackendConfig>,
    ) -> Result<Self, EngineError> {
        if let Some(parent) = db_path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(storage_err)?;
            }
        }
        let storage = SqliteStorage::open(db_path).map_err(storage_err)?;
        let engine = Self::from_storage_with_config(storage, cwd, acp_config)?;
        if let Some(parent) = db_path.parent().filter(|p| !p.as_os_str().is_empty()) {
            engine.set_state_dir(parent.to_path_buf());
        }
        Ok(engine)
    }

    pub fn set_state_dir(&self, state_dir: PathBuf) {
        if let Ok(mut guard) = self.runtime.state_dir.lock() {
            *guard = state_dir;
        }
    }

    pub fn set_allow_legacy_migration(&self, allow: bool) {
        self.runtime
            .allow_legacy_migration
            .store(allow, Ordering::Relaxed);
    }

    pub fn set_tool_approval_policy(&self, mode: &str) {
        self.runtime.refresh_policies_for_mode(mode);
    }

    pub fn with_command_discovery(self, discovery: Arc<dyn AgentCommandDiscoveryPort>) -> Self {
        if let Ok(mut guard) = self.runtime.command_discovery.lock() {
            *guard = Some(discovery);
        }
        self
    }

    #[cfg(test)]
    pub fn in_memory() -> Result<Self, EngineError> {
        let storage = SqliteStorage::in_memory().map_err(storage_err)?;
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        Self::from_storage_with_config(storage, cwd, None)
    }

    #[cfg(test)]
    pub fn from_storage(storage: SqliteStorage) -> Result<Self, EngineError> {
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        Self::from_storage_with_config(storage, cwd, None)
    }

    #[cfg(test)]
    pub fn from_storage_with_config(
        storage: SqliteStorage,
        cwd: PathBuf,
        acp_config: Option<AcpBackendConfig>,
    ) -> Result<Self, EngineError> {
        Self::with_dependencies(EngineDependencies::for_storage(
            Arc::new(storage),
            cwd,
            acp_config,
        ))
    }

    #[cfg(test)]
    pub(crate) fn set_test_quiet_timeout(&self, dur: Duration) {
        *self
            .runtime
            .unsolicited_quiet_timeout
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = dur;
    }

    #[cfg(test)]
    pub(crate) fn set_test_cancel_grace_timeout(&self, dur: Duration) {
        self.runtime.in_flight_turns.set_grace_timeout(dur);
    }

    #[cfg(test)]
    pub(crate) fn set_test_post_submit_done_timeout(&self, dur: Duration) {
        self.runtime
            .in_flight_turns
            .set_post_submit_done_timeout(dur);
    }

    #[doc(hidden)]
    pub fn set_subagent_removal_delay(&self, _dur: Duration) {}

    #[doc(hidden)]
    pub fn set_subagent_stale_quiet_threshold(&self, dur: Duration) {
        self.runtime.set_subagent_stale_quiet_threshold_all(dur);
    }

    #[doc(hidden)]
    pub fn set_subagent_terminal_ttls(&self, done_ttl: Duration, stale_ttl: Duration) {
        self.runtime
            .set_subagent_terminal_ttls_all(done_ttl, stale_ttl);
    }

    pub fn subscribe_tui_events(&self) -> mpsc::Receiver<EngineStreamEvent> {
        self.runtime.event_bus.subscribe()
    }

    pub fn list_execution_spans(&self, thread_id: &str) -> Result<Vec<ExecutionSpan>, EngineError> {
        let canonical = parse_typed_id::<ThreadId>(thread_id)
            .map(|tid| tid.0.to_string())
            .unwrap_or_else(|| thread_id.to_string());
        self.runtime
            .span_collector
            .list_spans(&canonical)
            .map_err(storage_err)
    }

    pub async fn shutdown(&self) {
        self.runtime.stop_subagent_sweep();
        self.runtime.race_coordinator.shutdown();
        self.runtime.diff_stat_refresh.shutdown();
        self.runtime.turn_queues.abort_all_workers();
        if let Ok(mut state) = self.runtime.state.lock() {
            state.active_acp_sessions.clear();
        }
        if let Err(err) = self.runtime.storage.reset_inflight_thread_statuses() {
            tracing::warn!(
                error = %err,
                "failed to reset in-flight thread statuses during shutdown"
            );
        }
        let now_ms = i64::try_from(now_epoch_ms()).unwrap_or(i64::MAX);
        if let Err(err) = self.runtime.storage.reconcile_running_races(now_ms) {
            tracing::warn!(
                error = %err,
                "failed to reconcile running races during shutdown"
            );
        }
        if let Ok(mut handle) = self.runtime.pty_notifier_handle.lock() {
            if let Some(h) = handle.take() {
                h.abort();
            }
        }
        let sessions: Vec<Arc<dyn TerminalPtyHandle>> = self
            .runtime
            .active_pty_sessions
            .lock()
            .map(|mut map| map.drain().map(|(_, s)| s).collect())
            .unwrap_or_default();
        if !sessions.is_empty() {
            let _ = tokio::task::spawn_blocking(move || drop(sessions)).await;
        }
        self.runtime.event_bus.clear();
        self.runtime.driver_registry.shutdown_all_drivers().await;
        self.runtime
            .driver_registry
            .shutdown_all_observers(&*self.runtime.subagent_observer);
        self.runtime.teardown_all_pod_scopes_async().await;
    }

    pub async fn set_tool_approval_policy_async(&self, mode: &str) -> Result<(), EngineError> {
        EngineEventPort::set_tool_approval_policy(self, mode).await
    }
}
