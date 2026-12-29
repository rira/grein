use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use grein_acp::{AcpMcpCapabilities, AcpSpawnConfig, AgentDriver, AgentDriverFactory};
use grein_core::port::dto::AgentProviderInfo;
use tokio::sync::Mutex as AsyncMutex;

const ACP_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);
pub(super) const ACP_SESSION_RPC_TIMEOUT: Duration = Duration::from_secs(20);
pub(super) const DRIVER_SHUTDOWN_TIMEOUT: Duration = Duration::from_millis(2500);

use super::super::ports::ProviderQuotaPort;
use super::super::types::{
    format_driver_failure, AcpBackendConfig, EngineError, RegisteredAgentProvider,
    CLOSE_SESSION_TIMEOUT,
};
use super::{
    ActiveAcpSession, DriverCapabilities, DriverSlot, EngineDependencies, EngineRuntime,
    EngineState,
};
use crate::subagent_watch::SubagentObserverPort;

pub(super) fn prune_evicted_sessions_locked(
    locked: &mut EngineState,
    mut matches: impl FnMut(&ActiveAcpSession) -> bool,
) -> Vec<String> {
    let mut removed_pairs = Vec::new();
    locked.active_acp_sessions.retain(|tid, s| {
        let remove = matches(s);
        if remove {
            removed_pairs.push((tid.clone(), s.session_id.clone()));
        }
        !remove
    });
    for (rt, rs) in &removed_pairs {
        EngineRuntime::prune_pending_permissions_locked(locked, Some(rt), Some(rs));
    }
    removed_pairs.into_iter().map(|(tid, _)| tid).collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CloseSessionOutcome {
    Closed,
    RpcError,
    TimedOut,
    DriverDead,
    MissingOrStaleGen,
}

pub(super) struct AcpProviderRuntime {
    pub(super) id: String,
    pub(super) plugin_id: String,
    pub(super) display_name: String,
    pub(super) kind: String,
    pub(super) available: bool,
    pub(super) executable: Option<String>,
    pub(super) args: Vec<String>,
    pub(super) auth_method: Option<String>,
    pub(super) install_hint: Option<String>,
    pub(super) driver_factory: Arc<dyn AgentDriverFactory>,
    pub(super) subagent_observer: Arc<dyn SubagentObserverPort>,
    pub(super) quota_provider: Option<Arc<dyn ProviderQuotaPort>>,
    pub(super) acp_drivers: AsyncMutex<HashMap<String, DriverSlot>>,
    scope_gates: Mutex<HashMap<String, Arc<AsyncMutex<()>>>>,
}

impl AcpProviderRuntime {
    pub(super) fn from_registered(reg: RegisteredAgentProvider) -> Self {
        Self {
            id: reg.id,
            plugin_id: reg.plugin_id,
            display_name: reg.display_name,
            kind: reg.kind,
            available: reg.available,
            executable: reg.executable,
            args: reg.args,
            auth_method: reg.auth_method,
            install_hint: reg.install_hint,
            driver_factory: reg.driver_factory,
            subagent_observer: reg.subagent_observer,
            quota_provider: reg.quota_provider,
            acp_drivers: AsyncMutex::new(HashMap::new()),
            scope_gates: Mutex::new(HashMap::new()),
        }
    }

    fn scope_gate(&self, scope_key: &str) -> Arc<AsyncMutex<()>> {
        let mut guard = self.scope_gates.lock().unwrap_or_else(|p| p.into_inner());
        Arc::clone(
            guard
                .entry(scope_key.to_string())
                .or_insert_with(|| Arc::new(AsyncMutex::new(()))),
        )
    }

    pub(super) fn acp_config(&self, cwd: &Path) -> Option<AcpBackendConfig> {
        if !self.available {
            return None;
        }
        let cmd = self
            .executable
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())?;
        Some(AcpBackendConfig {
            command: cmd.to_string(),
            args: self.args.clone(),
            auth_method: self.auth_method.clone(),
            cwd: cwd.to_path_buf(),
        })
    }

    pub(super) fn to_info(&self, is_default: bool) -> AgentProviderInfo {
        AgentProviderInfo {
            id: self.id.clone(),
            plugin_id: self.plugin_id.clone(),
            display_name: self.display_name.clone(),
            kind: self.kind.clone(),
            available: self.available,
            executable: self.executable.clone(),
            is_default,
            install_hint: self.install_hint.clone(),
        }
    }

    pub(super) async fn current_driver_if_running(
        &self,
        scope_key: &str,
        state: &Mutex<EngineState>,
    ) -> (Option<(Arc<dyn AgentDriver>, u64)>, Vec<String>) {
        let mut guard = self.acp_drivers.lock().await;
        if let Some(slot) = guard.get(scope_key) {
            if slot.driver.is_running() {
                return (
                    Some((Arc::clone(&slot.driver), slot.generation)),
                    Vec::new(),
                );
            }
            let dead_gen = slot.generation;
            guard.remove(scope_key);
            drop(guard);
            let evicted = if let Ok(mut locked) = state.lock() {
                prune_evicted_sessions_locked(&mut locked, |s| {
                    s.provider_id == self.id
                        && s.driver_scope_key == scope_key
                        && s.driver_gen == dead_gen
                })
            } else {
                Vec::new()
            };
            return (None, evicted);
        }
        (None, Vec::new())
    }

    pub(super) async fn ensure_driver(
        &self,
        scope_key: &str,
        spawn_cfg: &AcpSpawnConfig,
        gen_seq: &AtomicU64,
    ) -> Result<(Arc<dyn AgentDriver>, u64, bool, Option<AcpMcpCapabilities>), EngineError> {
        let (driver, generation, caps) = self
            .ensure_driver_with_caps(scope_key, spawn_cfg, gen_seq)
            .await?;
        Ok((
            driver,
            generation,
            caps.supports_image_prompts,
            caps.mcp_capabilities,
        ))
    }

    pub(super) async fn ensure_driver_with_caps(
        &self,
        scope_key: &str,
        spawn_cfg: &AcpSpawnConfig,
        gen_seq: &AtomicU64,
    ) -> Result<(Arc<dyn AgentDriver>, u64, DriverCapabilities), EngineError> {
        {
            let mut guard = self.acp_drivers.lock().await;
            if let Some(slot) = guard.get(scope_key) {
                if slot.driver.is_running() {
                    return Ok((Arc::clone(&slot.driver), slot.generation, slot.caps));
                }
                guard.remove(scope_key);
            }
        }

        let gate = self.scope_gate(scope_key);
        let _gate_guard = gate.lock().await;

        {
            let mut guard = self.acp_drivers.lock().await;
            if let Some(slot) = guard.get(scope_key) {
                if slot.driver.is_running() {
                    return Ok((Arc::clone(&slot.driver), slot.generation, slot.caps));
                }
                guard.remove(scope_key);
            }
        }

        let driver =
            tokio::time::timeout(ACP_HANDSHAKE_TIMEOUT, self.driver_factory.spawn(spawn_cfg))
                .await
                .map_err(|_| {
                    EngineError::Transport(format!(
                        "timed out spawning ACP agent `{}`",
                        spawn_cfg.command
                    ))
                })?
                .map_err(|e| {
                    EngineError::Transport(format!(
                        "failed to spawn ACP agent `{}`: {e}",
                        spawn_cfg.command
                    ))
                })?;
        let init_res = match tokio::time::timeout(ACP_HANDSHAKE_TIMEOUT, driver.initialize()).await
        {
            Ok(Ok(res)) => res,
            Ok(Err(e)) => {
                let msg = format_driver_failure("ACP initialize failed", &e, driver.as_ref());
                let _ = tokio::time::timeout(DRIVER_SHUTDOWN_TIMEOUT, driver.shutdown()).await;
                return Err(EngineError::Transport(msg));
            }
            Err(_) => {
                let _ = tokio::time::timeout(DRIVER_SHUTDOWN_TIMEOUT, driver.shutdown()).await;
                return Err(EngineError::Transport(format!(
                    "ACP initialize timed out for `{}`",
                    spawn_cfg.command
                )));
            }
        };
        if let Some(method) = spawn_cfg.auth_method.as_deref().filter(|m| !m.is_empty()) {
            match tokio::time::timeout(ACP_HANDSHAKE_TIMEOUT, driver.authenticate(method)).await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    let prefix = format!("ACP authenticate ({method}) failed");
                    let msg = format_driver_failure(&prefix, &e, driver.as_ref());
                    let _ = tokio::time::timeout(DRIVER_SHUTDOWN_TIMEOUT, driver.shutdown()).await;
                    return Err(EngineError::Transport(msg));
                }
                Err(_) => {
                    let _ = tokio::time::timeout(DRIVER_SHUTDOWN_TIMEOUT, driver.shutdown()).await;
                    return Err(EngineError::Transport(format!(
                        "ACP authenticate ({method}) timed out"
                    )));
                }
            }
        }
        let generation = gen_seq.fetch_add(1, Ordering::Relaxed);
        let caps = DriverCapabilities {
            supports_image_prompts: init_res.supports_image_prompts,
            load_session: init_res.load_session,
            session_capabilities: init_res.session_capabilities,
            mcp_capabilities: init_res.mcp_capabilities,
        };
        let mut guard = self.acp_drivers.lock().await;
        if let Some(existing) = guard.get(scope_key) {
            if existing.driver.is_running() {
                let result = (
                    Arc::clone(&existing.driver),
                    existing.generation,
                    existing.caps,
                );
                drop(guard);
                let _ = tokio::time::timeout(DRIVER_SHUTDOWN_TIMEOUT, driver.shutdown()).await;
                return Ok(result);
            }
        }
        guard.insert(
            scope_key.to_string(),
            DriverSlot {
                driver: Arc::clone(&driver),
                generation,
                caps,
            },
        );
        Ok((driver, generation, caps))
    }

    async fn invalidate_driver_and_sessions(
        &self,
        scope_key: &str,
        generation: u64,
        state: &Mutex<EngineState>,
    ) -> Vec<String> {
        let mut guard = self.acp_drivers.lock().await;
        if guard
            .get(scope_key)
            .is_some_and(|s| s.generation == generation)
        {
            guard.remove(scope_key);
        }
        drop(guard);
        if let Ok(mut locked) = state.lock() {
            prune_evicted_sessions_locked(&mut locked, |s| {
                s.provider_id == self.id
                    && s.driver_scope_key == scope_key
                    && s.driver_gen == generation
            })
        } else {
            Vec::new()
        }
    }

    pub(super) async fn invalidate_driver_if_dead(
        &self,
        scope_key: &str,
        driver: &Arc<dyn AgentDriver>,
        generation: u64,
        state: &Mutex<EngineState>,
    ) -> Vec<String> {
        if driver.is_running() {
            return Vec::new();
        }
        self.invalidate_driver_and_sessions(scope_key, generation, state)
            .await
    }

    pub(super) async fn force_invalidate_driver(
        &self,
        scope_key: &str,
        driver: &Arc<dyn AgentDriver>,
        generation: u64,
        state: &Mutex<EngineState>,
    ) -> Vec<String> {
        let removed = self
            .invalidate_driver_and_sessions(scope_key, generation, state)
            .await;
        let _ = tokio::time::timeout(DRIVER_SHUTDOWN_TIMEOUT, driver.shutdown()).await;
        removed
    }

    pub(super) async fn close_session_if_running(
        &self,
        scope_key: &str,
        session_id: &str,
        driver_gen: u64,
    ) -> (CloseSessionOutcome, Option<Arc<dyn AgentDriver>>) {
        let driver_opt = {
            let guard = self.acp_drivers.lock().await;
            guard
                .get(scope_key)
                .filter(|s| s.generation == driver_gen)
                .map(|s| Arc::clone(&s.driver))
        };
        let Some(driver) = driver_opt else {
            return (CloseSessionOutcome::MissingOrStaleGen, None);
        };
        if !driver.is_running() {
            return (CloseSessionOutcome::DriverDead, Some(driver));
        }
        match tokio::time::timeout(CLOSE_SESSION_TIMEOUT, driver.close_session(session_id)).await {
            Ok(Ok(())) => (CloseSessionOutcome::Closed, Some(driver)),
            Ok(Err(_)) => {
                let outcome = if !driver.is_running() {
                    CloseSessionOutcome::DriverDead
                } else {
                    CloseSessionOutcome::RpcError
                };
                (outcome, Some(driver))
            }
            Err(_) => (CloseSessionOutcome::TimedOut, Some(driver)),
        }
    }

    pub(super) async fn cancel_session(
        &self,
        scope_key: &str,
        session_id: &str,
        driver_gen: u64,
    ) -> Result<(), EngineError> {
        let driver = {
            let guard = self.acp_drivers.lock().await;
            guard
                .get(scope_key)
                .filter(|s| s.generation == driver_gen && s.driver.is_running())
                .map(|s| Arc::clone(&s.driver))
        };
        if let Some(driver) = driver {
            driver
                .cancel_session(session_id)
                .await
                .map_err(|e| EngineError::Transport(format!("cancel_session failed: {e}")))?;
        }
        Ok(())
    }

    pub(super) async fn shutdown_driver_for_scope(&self, scope_key: &str) {
        let gate = self.scope_gate(scope_key);
        let gate_guard = gate.lock().await;
        let slot = {
            let mut guard = self.acp_drivers.lock().await;
            guard.remove(scope_key)
        };
        if let Some(slot) = slot {
            if slot.driver.is_running() {
                let _ = tokio::time::timeout(DRIVER_SHUTDOWN_TIMEOUT, slot.driver.shutdown()).await;
            }
        }
        drop(gate_guard);
        drop(gate);
        if let Ok(mut gates) = self.scope_gates.lock() {
            if gates
                .get(scope_key)
                .is_some_and(|g| Arc::strong_count(g) == 1)
            {
                gates.remove(scope_key);
            }
        }
    }

    pub(super) async fn shutdown_driver(&self) {
        let slots: Vec<DriverSlot> = {
            let mut guard = self.acp_drivers.lock().await;
            guard.drain().map(|(_, s)| s).collect()
        };
        let mut tasks = tokio::task::JoinSet::new();
        for slot in slots {
            if slot.driver.is_running() {
                let driver = slot.driver;
                tasks.spawn(async move {
                    let _ = driver.shutdown().await;
                });
            }
        }
        if tasks.is_empty() {
            return;
        }
        let _ = tokio::time::timeout(DRIVER_SHUTDOWN_TIMEOUT, async {
            while tasks.join_next().await.is_some() {}
        })
        .await;
    }
}

pub(super) fn build_provider_registry(
    deps: &EngineDependencies,
) -> (
    HashMap<String, Arc<AcpProviderRuntime>>,
    Vec<String>,
    Option<String>,
) {
    let mut providers = HashMap::new();
    let mut provider_order = Vec::new();

    let source_list: Vec<RegisteredAgentProvider> = if !deps.providers.is_empty() {
        deps.providers.clone()
    } else if let Some(cfg) = deps.acp_config.as_ref() {
        let display_name = Path::new(&cfg.command)
            .file_stem()
            .and_then(|s| s.to_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("default")
            .to_string();
        vec![RegisteredAgentProvider {
            id: "default".to_string(),
            plugin_id: "agent.default".to_string(),
            display_name,
            kind: "acp".to_string(),
            available: true,
            executable: Some(cfg.command.clone()),
            args: cfg.args.clone(),
            auth_method: cfg.auth_method.clone(),
            install_hint: None,
            driver_factory: Arc::clone(&deps.agent_factory),
            subagent_observer: Arc::clone(&deps.subagent_observer),
            quota_provider: None,
        }]
    } else {
        Vec::new()
    };

    for mut reg in source_list {
        let key = if !reg.id.trim().is_empty() && !providers.contains_key(&reg.id) {
            reg.id.clone()
        } else if !reg.plugin_id.trim().is_empty() && !providers.contains_key(&reg.plugin_id) {
            reg.plugin_id.clone()
        } else {
            continue;
        };
        reg.id = key.clone();
        provider_order.push(key.clone());
        providers.insert(key, Arc::new(AcpProviderRuntime::from_registered(reg)));
    }

    let default_provider_id = provider_order
        .iter()
        .find(|id| providers.get(*id).is_some_and(|p| p.available))
        .cloned();

    (providers, provider_order, default_provider_id)
}
