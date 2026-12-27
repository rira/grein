use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use grein_acp::{
    AcpMcpCapabilities, AcpMcpServer, AcpPermissionOption, AcpSessionCapabilities, AcpSpawnConfig,
    AgentDriver, PermissionPolicyPort, PolicyGate, ToolInvocationRequest,
};
use grein_core::model::{NodeId, Thread};
use grein_core::port::dto::{
    AgentConfigOption, AgentSlashCommand, ContextUsage, EngineStreamEvent, PlanEntry,
    SubagentSnapshot,
};
use grein_core::port::outbound::PreferenceRepository;
use grein_core::profiles::{IsolationBackend, ProfileConfig, ProfilePolicyConfig};
use serde_json::Value;
use tokio::sync::{mpsc, oneshot, watch, Mutex as AsyncMutex, Notify, OwnedMutexGuard};

use super::super::ports::{AgentIsolationPort, IsolationBackendKey, PreparedSpawn};
use super::super::types::{now_epoch_ms, EngineError};
use super::providers::{build_provider_registry, AcpProviderRuntime, DRIVER_SHUTDOWN_TIMEOUT};
use super::{EngineDependencies, EventBus};
use crate::subagent_watch::SubagentObserverPort;

#[allow(clippy::enum_variant_names)]
pub(super) enum SessionListenerCmd {
    PrepareSolicited {
        reply_tx: oneshot::Sender<NodeId>,
    },
    StartSolicited {
        user_node_id: NodeId,
        done_tx: oneshot::Sender<Result<NodeId, EngineError>>,
        ack_tx: oneshot::Sender<()>,
    },
    AbortSolicited {
        ack_tx: oneshot::Sender<bool>,
    },
    CancelSolicited {
        ack_tx: oneshot::Sender<bool>,
    },
    CancelUnsolicited,
    RestoreWaitingAfterPermission {
        session_id: String,
    },
    RearmUnsolicitedAfterPermission {
        session_id: String,
    },
    SyncLeaf(NodeId),
}

pub(super) struct ActiveAcpSession {
    pub(super) provider_id: String,
    pub(super) driver_scope_key: String,
    pub(super) session_id: String,
    pub(super) driver_gen: u64,
    pub(super) supports_image_prompts: bool,
    pub(super) model: Option<String>,
    pub(super) mode: Option<String>,
    pub effort: Option<String>,
    pub(super) config_options: Vec<AgentConfigOption>,
    pub(super) available_commands: Vec<AgentSlashCommand>,
    pub(super) commands_settled: bool,
    pub(super) has_legacy_model: bool,
    pub(super) has_legacy_mode: bool,
    pub(super) pending_landmarks: Vec<String>,
    pub plan_entries: Vec<PlanEntry>,
    pub context_usage: Option<ContextUsage>,
    pub(super) cmd_tx: mpsc::UnboundedSender<SessionListenerCmd>,
    pub(super) commands_notify: Arc<Notify>,
    pub(super) listener_handle: Option<tokio::task::JoinHandle<()>>,
}

impl Drop for ActiveAcpSession {
    fn drop(&mut self) {
        if let Some(handle) = self.listener_handle.take() {
            handle.abort();
        }
    }
}

#[derive(Clone)]
pub(super) struct ActiveSessionHandle {
    pub(super) session_id: String,
    pub(super) driver_gen: u64,
    pub(super) supports_image_prompts: bool,
    pub(super) cmd_tx: mpsc::UnboundedSender<SessionListenerCmd>,
}

pub(super) struct PendingPermissionRecord {
    pub(super) driver: Arc<dyn AgentDriver>,
    pub(super) json_rpc_id: Value,
    pub(super) options: Vec<AcpPermissionOption>,
    pub(super) session_id: String,
    pub(super) thread_id: String,
    pub(super) request: ToolInvocationRequest,
    pub(super) policy_gate: Option<Arc<dyn PermissionPolicyPort>>,
}

#[derive(Clone, Copy)]
pub(super) struct DriverCapabilities {
    pub(super) supports_image_prompts: bool,
    pub(super) load_session: bool,
    pub(super) session_capabilities: AcpSessionCapabilities,
    pub(super) mcp_capabilities: Option<AcpMcpCapabilities>,
}

pub(super) struct DriverSlot {
    pub(super) driver: Arc<dyn AgentDriver>,
    pub(super) generation: u64,
    pub(super) caps: DriverCapabilities,
}

#[derive(Default)]
pub(super) struct EngineState {
    pub(super) last_node: Option<NodeId>,
    pub(super) active_acp_sessions: HashMap<String, ActiveAcpSession>,
    pub(super) pending_permissions: HashMap<String, PendingPermissionRecord>,
    pub(super) default_config: HashMap<String, HashMap<String, String>>,
    pub(super) pending_thread_config: HashMap<String, HashMap<String, String>>,
}

pub(super) struct ConfigTarget<'a> {
    pub(super) config_id: &'a str,
    pub(super) value: &'a str,
    pub(super) is_model_hint: bool,
    pub(super) is_mode_hint: bool,
    pub(super) is_effort_hint: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SubagentOrigin {
    InvokeSubagent,
    ClaudeAgent,
}

#[derive(Clone)]
pub(super) struct TrackedLayer1Subagent {
    pub(super) snapshot: SubagentSnapshot,
    pub(super) origin: SubagentOrigin,
    pub(super) run_in_background: bool,
    pub(super) launched_turn_seq: u64,
    pub(super) launched_unsolicited: bool,
    pub(super) launched_wakeup_seq: u64,
}

pub(super) type ProfilePolicyEntry = (String, ProfilePolicyConfig, Arc<PolicyGate>);
pub(super) type ProfilePolicyGateMap = HashMap<(String, PathBuf), ProfilePolicyEntry>;

pub(super) struct PassthroughAgentIsolation;

impl AgentIsolationPort for PassthroughAgentIsolation {
    fn prepare_spawn(
        &self,
        _profile: &ProfileConfig,
        _scope_key: &str,
        _workspace_dir: &Path,
        base_spawn: AcpSpawnConfig,
        _state_dir: &Path,
    ) -> Result<PreparedSpawn, String> {
        Ok(PreparedSpawn {
            spawn_config: base_spawn,
            mcp_servers: Vec::<AcpMcpServer>::new(),
            pod_name: None,
            session_cwd: None,
        })
    }
}

#[derive(Default)]
pub(super) struct ThreadLockRegistry {
    locks: Mutex<HashMap<String, Arc<AsyncMutex<()>>>>,
}

impl ThreadLockRegistry {
    pub(super) fn get_or_insert(
        &self,
        thread_id: &str,
    ) -> Result<Arc<AsyncMutex<()>>, EngineError> {
        let mut guard = self
            .locks
            .lock()
            .map_err(|_| EngineError::Storage("thread lock registry poisoned".to_string()))?;
        Ok(Arc::clone(
            guard
                .entry(thread_id.to_string())
                .or_insert_with(|| Arc::new(AsyncMutex::new(()))),
        ))
    }

    pub(super) async fn acquire(
        &self,
        thread_id: &str,
    ) -> Result<OwnedMutexGuard<()>, EngineError> {
        let mutex = self.get_or_insert(thread_id)?;
        Ok(mutex.lock_owned().await)
    }

    pub(super) fn try_acquire(
        &self,
        thread_id: &str,
    ) -> Result<Option<OwnedMutexGuard<()>>, EngineError> {
        let mutex = self.get_or_insert(thread_id)?;
        Ok(mutex.try_lock_owned().ok())
    }

    pub(super) fn busy_thread_ids(&self) -> Vec<String> {
        let Ok(guard) = self.locks.lock() else {
            return Vec::new();
        };
        guard
            .iter()
            .filter(|&(_, mutex)| mutex.try_lock().is_err())
            .map(|(tid, _)| tid.clone())
            .collect()
    }

    pub(super) fn remove(&self, thread_id: &str) {
        if let Ok(mut guard) = self.locks.lock() {
            guard.remove(thread_id);
        }
    }
}

const DEFAULT_CANCEL_GRACE_TIMEOUT: Duration = Duration::from_millis(2500);

#[derive(Clone)]
pub(super) struct InFlightTurnHandle {
    pub(super) seq: u64,
    pub(super) force_abort_tx: watch::Sender<bool>,
    pub(super) done_watch: watch::Receiver<bool>,
    pub(super) started_at_ms: u64,
    pub(super) last_activity_at_ms: Arc<AtomicU64>,
}

pub(super) struct InFlightTurnRegistry {
    turns: Mutex<HashMap<String, InFlightTurnHandle>>,
    next_seq: AtomicU64,
    grace_timeout: Mutex<Duration>,
}

impl Default for InFlightTurnRegistry {
    fn default() -> Self {
        Self {
            turns: Mutex::new(HashMap::new()),
            next_seq: AtomicU64::new(1),
            grace_timeout: Mutex::new(DEFAULT_CANCEL_GRACE_TIMEOUT),
        }
    }
}

impl InFlightTurnRegistry {
    pub(super) fn grace_timeout(&self) -> Duration {
        *self.grace_timeout.lock().unwrap_or_else(|p| p.into_inner())
    }

    #[cfg(test)]
    pub(super) fn set_grace_timeout(&self, dur: Duration) {
        *self.grace_timeout.lock().unwrap_or_else(|p| p.into_inner()) = dur;
    }

    pub(super) fn register(
        &self,
        thread_id: &str,
        force_abort_tx: watch::Sender<bool>,
        done_watch: watch::Receiver<bool>,
    ) -> u64 {
        let seq = self.next_seq.fetch_add(1, Ordering::Relaxed);
        let now_ms = now_epoch_ms();
        if let Ok(mut guard) = self.turns.lock() {
            guard.insert(
                thread_id.to_string(),
                InFlightTurnHandle {
                    seq,
                    force_abort_tx,
                    done_watch,
                    started_at_ms: now_ms,
                    last_activity_at_ms: Arc::new(AtomicU64::new(now_ms)),
                },
            );
        }
        seq
    }

    pub(super) fn touch_activity(&self, thread_id: &str) {
        self.touch_activity_at(thread_id, now_epoch_ms());
    }

    pub(super) fn touch_activity_at(&self, thread_id: &str, now_ms: u64) {
        if let Ok(guard) = self.turns.lock() {
            if let Some(handle) = guard.get(thread_id) {
                handle
                    .last_activity_at_ms
                    .fetch_max(now_ms, Ordering::Relaxed);
            }
        }
    }

    pub(super) fn touch_activity_for_event(&self, event: &EngineStreamEvent) {
        let thread_id = match event {
            EngineStreamEvent::UserTurnStarted { thread_id, .. }
            | EngineStreamEvent::StreamChunk { thread_id, .. }
            | EngineStreamEvent::ThoughtChunk { thread_id, .. }
            | EngineStreamEvent::ToolInvoked { thread_id, .. }
            | EngineStreamEvent::ToolProgress { thread_id, .. }
            | EngineStreamEvent::ToolResult { thread_id, .. }
            | EngineStreamEvent::ToolActivityUpdated { thread_id, .. }
            | EngineStreamEvent::PlanUpdated { thread_id, .. }
            | EngineStreamEvent::SubagentUpdated { thread_id, .. }
            | EngineStreamEvent::SubagentTranscriptUpdated { thread_id, .. }
            | EngineStreamEvent::ExecutionSpanUpdated { thread_id, .. }
            | EngineStreamEvent::PermissionRequested {
                thread_id: Some(thread_id),
                ..
            } => thread_id.as_str(),
            EngineStreamEvent::ThreadStatusChanged { thread_id, status }
                if matches!(
                    status.as_str(),
                    "waiting" | "streaming" | "executing" | "thinking" | "connecting"
                ) =>
            {
                thread_id.as_str()
            }
            _ => return,
        };
        self.touch_activity(thread_id);
    }

    pub(super) fn all_activity_timestamps(&self) -> HashMap<String, (u64, u64)> {
        self.turns
            .lock()
            .map(|guard| {
                guard
                    .iter()
                    .map(|(tid, handle)| {
                        (
                            tid.clone(),
                            (
                                handle.started_at_ms,
                                handle.last_activity_at_ms.load(Ordering::Relaxed),
                            ),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    pub(super) fn get(&self, thread_id: &str) -> Option<InFlightTurnHandle> {
        self.turns
            .lock()
            .ok()
            .and_then(|guard| guard.get(thread_id).cloned())
    }

    pub(super) fn active_thread_ids(&self) -> Vec<String> {
        self.turns
            .lock()
            .map(|guard| guard.keys().cloned().collect())
            .unwrap_or_default()
    }

    pub(super) fn remove_if_seq(&self, thread_id: &str, seq: u64) {
        if let Ok(mut guard) = self.turns.lock() {
            if guard.get(thread_id).is_some_and(|e| e.seq == seq) {
                guard.remove(thread_id);
            }
        }
    }
}

pub(super) struct InFlightTurnGuard {
    pub(super) runtime: Arc<super::EngineRuntime>,
    pub(super) thread_id: String,
    pub(super) seq: u64,
    pub(super) turn_guard: Option<OwnedMutexGuard<()>>,
    pub(super) active_turn_guard: Option<super::turn_queue::ActiveTurnGuard>,
    pub(super) done_tx: watch::Sender<bool>,
}

impl Drop for InFlightTurnGuard {
    fn drop(&mut self) {
        self.runtime
            .in_flight_turns
            .remove_if_seq(&self.thread_id, self.seq);
        drop(self.active_turn_guard.take());
        drop(self.turn_guard.take());
        let _ = self.done_tx.send(true);
    }
}

pub(super) struct StartupCancelToken {
    cancelled: AtomicBool,
    notify: Notify,
}

impl StartupCancelToken {
    fn new() -> Self {
        Self {
            cancelled: AtomicBool::new(false),
            notify: Notify::new(),
        }
    }

    pub(super) fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
    }

    pub(super) fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    pub(super) async fn cancelled(&self) {
        loop {
            let notified = self.notify.notified();
            if self.is_cancelled() {
                return;
            }
            notified.await;
        }
    }
}

#[derive(Default)]
pub(super) struct StartupCancelRegistry {
    tokens: Mutex<HashMap<String, Arc<StartupCancelToken>>>,
}

impl StartupCancelRegistry {
    pub(super) fn register(&self, thread_id: &str) -> Arc<StartupCancelToken> {
        let token = Arc::new(StartupCancelToken::new());
        if let Ok(mut guard) = self.tokens.lock() {
            guard.insert(thread_id.to_string(), Arc::clone(&token));
        }
        token
    }

    pub(super) fn trigger(&self, thread_id: &str) -> bool {
        let token = self
            .tokens
            .lock()
            .ok()
            .and_then(|guard| guard.get(thread_id).cloned());
        if let Some(tok) = token {
            tok.cancel();
            true
        } else {
            false
        }
    }

    pub(super) fn is_cancelled(&self, thread_id: &str) -> bool {
        self.tokens
            .lock()
            .ok()
            .and_then(|guard| guard.get(thread_id).map(|t| t.is_cancelled()))
            .unwrap_or(false)
    }

    pub(super) fn remove_if_same(&self, thread_id: &str, token: &Arc<StartupCancelToken>) {
        if let Ok(mut guard) = self.tokens.lock() {
            if guard.get(thread_id).is_some_and(|t| Arc::ptr_eq(t, token)) {
                guard.remove(thread_id);
            }
        }
    }
}

pub(super) struct StartupCancelGuard {
    runtime: Arc<super::EngineRuntime>,
    thread_id: String,
    token: Arc<StartupCancelToken>,
    active: bool,
}

impl StartupCancelGuard {
    pub(super) fn new(runtime: Arc<super::EngineRuntime>, thread_id: &str) -> Self {
        let token = runtime.startup_cancels.register(thread_id);
        Self {
            runtime,
            thread_id: thread_id.to_string(),
            token,
            active: true,
        }
    }

    pub(super) async fn cancelled(&self) {
        self.token.cancelled().await;
    }

    pub(super) fn is_cancelled(&self) -> bool {
        self.token.is_cancelled()
    }

    pub(super) fn clear_and_check_cancelled(&mut self) -> bool {
        if self.active {
            self.active = false;
            self.runtime
                .startup_cancels
                .remove_if_same(&self.thread_id, &self.token);
        }
        self.token.is_cancelled()
    }
}

impl Drop for StartupCancelGuard {
    fn drop(&mut self) {
        if self.active {
            self.runtime
                .startup_cancels
                .remove_if_same(&self.thread_id, &self.token);
        }
    }
}

pub(super) struct DriverRegistry {
    pub(in crate::engine::in_process) providers: HashMap<String, Arc<AcpProviderRuntime>>,
    pub(super) provider_order: Vec<String>,
    pub(super) default_provider_id: Option<String>,
    pub(super) driver_gen_seq: AtomicU64,
    isolation_backends: HashMap<IsolationBackendKey, Arc<dyn AgentIsolationPort>>,
    fallback_isolation: Arc<dyn AgentIsolationPort>,
    active_pod_scopes: Mutex<HashSet<String>>,
}

impl DriverRegistry {
    pub(super) fn from_deps(deps: &EngineDependencies, event_bus: &EventBus) -> Self {
        let (providers, provider_order, default_provider_id) = build_provider_registry(deps);
        deps.subagent_observer
            .attach_emitter(event_bus.emitter_callback());
        for id in &provider_order {
            if let Some(provider) = providers.get(id) {
                provider
                    .subagent_observer
                    .attach_emitter(event_bus.emitter_callback());
            }
        }
        Self {
            providers,
            provider_order,
            default_provider_id,
            driver_gen_seq: AtomicU64::new(1),
            isolation_backends: deps.isolation_backends.clone(),
            fallback_isolation: Arc::new(PassthroughAgentIsolation),
            active_pod_scopes: Mutex::new(HashSet::new()),
        }
    }

    pub(super) fn next_generation_seq(&self) -> &AtomicU64 {
        &self.driver_gen_seq
    }

    pub(super) fn isolation_for(&self, backend: IsolationBackend) -> Arc<dyn AgentIsolationPort> {
        self.isolation_backends
            .get(&IsolationBackendKey(backend))
            .cloned()
            .unwrap_or_else(|| Arc::clone(&self.fallback_isolation))
    }

    pub(super) fn track_pod_scope(&self, scope_key: String) {
        if let Ok(mut pods) = self.active_pod_scopes.lock() {
            pods.insert(scope_key);
        }
    }

    pub(super) fn take_pod_scope(&self, scope_key: &str) -> bool {
        self.active_pod_scopes
            .lock()
            .map(|mut set| set.remove(scope_key))
            .unwrap_or(false)
    }

    pub(super) fn drain_pod_scopes(&self) -> Vec<String> {
        self.active_pod_scopes
            .lock()
            .map(|mut set| set.drain().collect())
            .unwrap_or_default()
    }

    pub(super) fn all_isolations(&self) -> Vec<Arc<dyn AgentIsolationPort>> {
        self.isolation_backends.values().cloned().collect()
    }

    pub(super) fn get(&self, provider_id: &str) -> Option<&Arc<AcpProviderRuntime>> {
        self.providers.get(provider_id)
    }

    pub(super) fn find_provider(&self, query: &str) -> Option<Arc<AcpProviderRuntime>> {
        let needle = query.trim();
        if needle.is_empty() {
            return None;
        }
        let extractors: [fn(&AcpProviderRuntime) -> &str; 3] = [
            |p| p.id.as_str(),
            |p| p.plugin_id.as_str(),
            |p| p.display_name.as_str(),
        ];
        for extractor in extractors {
            for id in &self.provider_order {
                if let Some(p) = self.providers.get(id) {
                    if extractor(p).eq_ignore_ascii_case(needle) {
                        return Some(Arc::clone(p));
                    }
                }
            }
        }
        None
    }

    pub(super) fn unavailable_provider_error(p: &AcpProviderRuntime) -> EngineError {
        let mut msg = format!(
            "agent provider `{}` ({}) is not available (executable not found)",
            p.id, p.display_name
        );
        if let Some(hint) = p
            .install_hint
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            msg.push_str(&format!("; install with: {hint}"));
        }
        EngineError::InvalidParams(msg)
    }

    pub(super) fn require_available_provider(
        &self,
        query: &str,
    ) -> Result<Arc<AcpProviderRuntime>, EngineError> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Err(EngineError::InvalidParams(
                "agent provider must not be empty".to_string(),
            ));
        }
        let Some(provider) = self.find_provider(trimmed) else {
            return Err(EngineError::InvalidParams(format!(
                "unknown agent provider `{trimmed}`"
            )));
        };
        if !provider.available {
            return Err(Self::unavailable_provider_error(&provider));
        }
        Ok(provider)
    }

    pub(super) fn effective_available_default_provider(
        &self,
        prefs: Option<&Arc<dyn PreferenceRepository>>,
    ) -> Option<Arc<AcpProviderRuntime>> {
        if let Some(prefs) = prefs {
            if let Ok(Some(pref_val)) = prefs.get("ui", "default_agent_provider") {
                if let Some(p) = self.find_provider(&pref_val).filter(|p| p.available) {
                    return Some(p);
                }
            }
        }
        if let Some(def_id) = self.default_provider_id.as_deref() {
            if let Some(p) = self.providers.get(def_id).filter(|p| p.available) {
                return Some(Arc::clone(p));
            }
        }
        self.provider_order
            .iter()
            .find_map(|id| self.providers.get(id).filter(|p| p.available).cloned())
    }

    pub(super) fn effective_display_default_id(
        &self,
        prefs: Option<&Arc<dyn PreferenceRepository>>,
    ) -> Option<String> {
        self.effective_available_default_provider(prefs)
            .map(|p| p.id.clone())
            .or_else(|| self.provider_order.first().cloned())
    }

    pub(super) fn has_any_available_provider(&self) -> bool {
        self.provider_order
            .iter()
            .any(|id| self.providers.get(id).is_some_and(|p| p.available))
    }

    pub(super) fn resolve_runtime_for_thread(
        &self,
        thread: &Thread,
        prefs: Option<&Arc<dyn PreferenceRepository>>,
    ) -> Result<Option<Arc<AcpProviderRuntime>>, EngineError> {
        if let Some(raw) = thread
            .agent_provider
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if let Some(p) = self.find_provider(raw) {
                if p.available {
                    return Ok(Some(p));
                }
                return Err(Self::unavailable_provider_error(&p));
            }
            if self.providers.is_empty() {
                return Ok(None);
            }
            return Err(EngineError::InvalidParams(format!(
                "unknown agent provider `{raw}`"
            )));
        }
        Ok(self.effective_available_default_provider(prefs))
    }

    pub(super) fn clear_thread_from_all_observers(
        &self,
        thread_id: &str,
        root_observer: &dyn SubagentObserverPort,
    ) {
        for id in &self.provider_order {
            if let Some(p) = self.providers.get(id) {
                p.subagent_observer.clear_thread(thread_id);
            }
        }
        root_observer.clear_thread(thread_id);
    }

    pub(super) fn shutdown_all_observers(&self, root_observer: &dyn SubagentObserverPort) {
        for id in &self.provider_order {
            if let Some(p) = self.providers.get(id) {
                p.subagent_observer.shutdown();
            }
        }
        root_observer.shutdown();
    }

    pub(super) async fn shutdown_drivers_for_scope(&self, scope_key: &str) {
        for id in &self.provider_order {
            if let Some(p) = self.providers.get(id) {
                p.shutdown_driver_for_scope(scope_key).await;
            }
        }
    }

    pub(super) async fn shutdown_all_drivers(&self) {
        for id in &self.provider_order {
            if let Some(p) = self.providers.get(id) {
                p.shutdown_driver().await;
            }
        }
    }

    /// Best-effort teardown invoked from `Drop`, where async `.await` is unavailable.
    /// Detaches a `JoinSet` bounded by [`DRIVER_SHUTDOWN_TIMEOUT`] (on the current Tokio
    /// runtime when present, or a temporary OS thread otherwise) to shut down live ACP
    /// drivers without blocking `Drop`. `AcpDriver` handles only send shutdown commands
    /// over channels/process handles that remain safe when driven on the fallback
    /// `current_thread` runtime. Callers should prefer explicit `engine.shutdown().await`
    /// for deterministic, awaited teardown.
    pub(super) fn shutdown_all_drivers_on_drop(&self) {
        let mut live_drivers = Vec::new();
        let mut contended_providers = Vec::new();
        for id in &self.provider_order {
            if let Some(p) = self.providers.get(id) {
                match p.acp_drivers.try_lock() {
                    Ok(mut guard) => {
                        for (_, slot) in guard.drain() {
                            if slot.driver.is_running() {
                                live_drivers.push(slot.driver);
                            }
                        }
                    }
                    Err(_) => contended_providers.push(Arc::clone(p)),
                }
            }
        }
        if live_drivers.is_empty() && contended_providers.is_empty() {
            return;
        }
        let shutdown_fut = async move {
            let _ = tokio::time::timeout(DRIVER_SHUTDOWN_TIMEOUT, async move {
                let mut tasks = tokio::task::JoinSet::new();
                for driver in live_drivers {
                    tasks.spawn(async move {
                        let _ = driver.shutdown().await;
                    });
                }
                for provider in contended_providers {
                    tasks.spawn(async move {
                        provider.shutdown_driver().await;
                    });
                }
                while tasks.join_next().await.is_some() {}
            })
            .await;
        };
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(shutdown_fut);
        } else {
            let _ = std::thread::Builder::new()
                .name("grein-driver-shutdown".to_string())
                .spawn(move || {
                    if let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                    {
                        rt.block_on(shutdown_fut);
                    }
                });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn register_dummy(reg: &InFlightTurnRegistry, thread_id: &str) -> u64 {
        let (abort_tx, _abort_rx) = watch::channel(false);
        let (_done_tx, done_rx) = watch::channel(false);
        reg.register(thread_id, abort_tx, done_rx)
    }

    #[test]
    fn register_initializes_positive_activity_timestamps_and_remove_drops_them() {
        let reg = InFlightTurnRegistry::default();
        let seq = register_dummy(&reg, "t-1");

        let all = reg.all_activity_timestamps();
        assert_eq!(all.len(), 1);
        let &(started, last) = all.get("t-1").expect("t-1 registered");
        assert!(started > 0);
        assert_eq!(last, started);

        reg.remove_if_seq("t-1", seq.wrapping_add(1));
        assert!(reg.all_activity_timestamps().contains_key("t-1"));

        reg.remove_if_seq("t-1", seq);
        assert!(reg.all_activity_timestamps().is_empty());
    }

    #[test]
    fn touch_activity_is_monotonic_and_filters_events() {
        let reg = InFlightTurnRegistry::default();
        let _seq = register_dummy(&reg, "t-1");

        let handle = reg.get("t-1").expect("handle exists");
        let base = handle.started_at_ms;
        let rewound = base.saturating_sub(5_000);

        handle.last_activity_at_ms.store(rewound, Ordering::Relaxed);
        reg.touch_activity_at("t-1", base.saturating_add(2_000));
        assert_eq!(
            handle.last_activity_at_ms.load(Ordering::Relaxed),
            base.saturating_add(2_000)
        );
        reg.touch_activity_at("t-1", base.saturating_add(500));
        assert_eq!(
            handle.last_activity_at_ms.load(Ordering::Relaxed),
            base.saturating_add(2_000)
        );

        handle.last_activity_at_ms.store(rewound, Ordering::Relaxed);
        let ignored = [
            EngineStreamEvent::TurnQueueUpdated {
                thread_id: "t-1".to_string(),
                queued: Vec::new(),
                paused: false,
            },
            EngineStreamEvent::ThreadTitleUpdated {
                thread_id: "t-1".to_string(),
                title: "Renamed".to_string(),
            },
            EngineStreamEvent::ThreadStatusChanged {
                thread_id: "t-1".to_string(),
                status: "idle".to_string(),
            },
            EngineStreamEvent::PermissionRequested {
                request_id: "r-1".to_string(),
                description: "no thread".to_string(),
                thread_id: None,
                tool_name: None,
                options: Vec::new(),
            },
        ];
        for ev in &ignored {
            reg.touch_activity_for_event(ev);
            assert_eq!(
                handle.last_activity_at_ms.load(Ordering::Relaxed),
                rewound,
                "ignored event must not advance activity: {ev:?}"
            );
        }

        let progress_events = [
            EngineStreamEvent::StreamChunk {
                thread_id: "t-1".to_string(),
                content: "hi".to_string(),
            },
            EngineStreamEvent::ThreadStatusChanged {
                thread_id: "t-1".to_string(),
                status: "waiting".to_string(),
            },
            EngineStreamEvent::PermissionRequested {
                request_id: "r-2".to_string(),
                description: "allow?".to_string(),
                thread_id: Some("t-1".to_string()),
                tool_name: Some("bash".to_string()),
                options: Vec::new(),
            },
        ];
        for ev in &progress_events {
            handle.last_activity_at_ms.store(rewound, Ordering::Relaxed);
            reg.touch_activity_for_event(ev);
            assert!(
                handle.last_activity_at_ms.load(Ordering::Relaxed) >= base,
                "progress event must advance activity: {ev:?}"
            );
        }
    }
}
