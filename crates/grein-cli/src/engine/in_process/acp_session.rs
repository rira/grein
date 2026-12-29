use std::sync::Arc;

use grein_acp::{
    filter_supported_mcp_servers, AcpSessionInfo, AgentDriver, AgentDriverError, DriverEvent,
};
use grein_core::model::{NodeId, ThreadId};
use grein_core::port::dto::{
    AgentConfigOption, AgentOptionsSnapshot, AgentSlashCommand, ContextUsage, EngineStreamEvent,
    PlanEntry,
};
use grein_core::sync::ContextCompiler;
use tokio::sync::mpsc;

use super::super::ports::PreparedSpawn;
use super::super::types::{
    acp_config_option_to_core, driver_err_to_engine, extract_model_mode_effort_from_options,
    format_driver_failure, is_effort_key, is_effort_option, is_internal_root_node, is_mode_option,
    is_model_option, is_unsupported_method_error, merge_updated_config_options,
    normalize_session_config_options, storage_err, AcpBackendConfig, EngineError,
    ACP_SYSTEM_PROMPT_MAX_CHARS,
};
use super::listener::spawn_session_listener_with_observer;
use super::providers::AcpProviderRuntime;
use super::{ActiveAcpSession, ActiveSessionHandle, ConfigTarget, EngineRuntime, EngineState};

pub(super) struct AppliedConfigUpdate {
    pub(super) snapshot: AgentOptionsSnapshot,
    pub(super) model: Option<String>,
    pub(super) mode: Option<String>,
    pub(super) effort: Option<String>,
}

pub(super) enum ConfigApplyError {
    Timeout(EngineError),
    Other(EngineError),
}

impl ConfigApplyError {
    pub(super) fn into_engine_error(self) -> EngineError {
        match self {
            Self::Timeout(err) | Self::Other(err) => err,
        }
    }
}

#[derive(Default)]
struct SessionMetaFallback {
    model: Option<String>,
    mode: Option<String>,
    effort: Option<String>,
    config_options: Vec<AgentConfigOption>,
    available_commands: Vec<AgentSlashCommand>,
    plan_entries: Vec<PlanEntry>,
}

#[derive(Default)]
pub(super) struct ReplaySessionSeed {
    pub(super) model: Option<String>,
    pub(super) mode: Option<String>,
    pub(super) effort: Option<String>,
    pub(super) config_options: Vec<AgentConfigOption>,
    pub(super) available_commands: Vec<AgentSlashCommand>,
    pub(super) plan_entries: Vec<PlanEntry>,
    pub(super) context_usage: Option<ContextUsage>,
}

struct PartialSessionGuard {
    runtime: Arc<EngineRuntime>,
    driver: Option<Arc<dyn AgentDriver>>,
    thread_id: String,
    session_id: String,
    driver_gen: u64,
    armed: bool,
}

impl PartialSessionGuard {
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for PartialSessionGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        if let Ok(mut state) = self.runtime.lock() {
            let matches = state
                .active_acp_sessions
                .get(&self.thread_id)
                .is_some_and(|e| {
                    e.session_id == self.session_id && e.driver_gen == self.driver_gen
                });
            if matches {
                state.active_acp_sessions.remove(&self.thread_id);
                EngineRuntime::prune_pending_permissions_locked(
                    &mut state,
                    Some(&self.thread_id),
                    Some(&self.session_id),
                );
            }
        }
        if let Some(driver) = self.driver.take() {
            if driver.is_running() {
                if let Ok(handle) = tokio::runtime::Handle::try_current() {
                    let sid = self.session_id.clone();
                    handle.spawn(async move {
                        let _ = tokio::time::timeout(
                            super::super::types::CLOSE_SESSION_TIMEOUT,
                            driver.close_session(&sid),
                        )
                        .await;
                    });
                }
            }
        }
    }
}

impl EngineRuntime {
    pub(super) async fn run_session_rpc_timeout<T, F>(
        &self,
        op_name: &str,
        provider: &AcpProviderRuntime,
        driver_scope_key: &str,
        driver: &Arc<dyn AgentDriver>,
        driver_gen: u64,
        fut: F,
    ) -> Result<Result<T, AgentDriverError>, EngineError>
    where
        F: std::future::Future<Output = Result<T, AgentDriverError>>,
    {
        match tokio::time::timeout(self.session_rpc_timeout, fut).await {
            Ok(res) => Ok(res),
            Err(_elapsed) => {
                tracing::warn!(
                    op = op_name,
                    timeout_ms = self.session_rpc_timeout.as_millis() as u64,
                    "ACP session RPC timed out; force-invalidating wedged driver"
                );
                let invalidated = provider
                    .force_invalidate_driver(driver_scope_key, driver, driver_gen, &self.state)
                    .await;
                for tid in invalidated {
                    self.reconcile_parent_idle(&tid, true);
                }
                Err(EngineError::Transport(format!(
                    "ACP {op_name} timed out after {}ms",
                    self.session_rpc_timeout.as_millis()
                )))
            }
        }
    }

    pub(super) async fn apply_config_to_driver(
        &self,
        provider: &AcpProviderRuntime,
        driver_scope_key: &str,
        driver: &Arc<dyn AgentDriver>,
        driver_gen: u64,
        session_id: &str,
        target: &ConfigTarget<'_>,
    ) -> Result<Option<Vec<AgentConfigOption>>, ConfigApplyError> {
        let set_res = self
            .run_session_rpc_timeout(
                "set_config_option",
                provider,
                driver_scope_key,
                driver,
                driver_gen,
                driver.set_config_option(session_id, target.config_id, target.value),
            )
            .await
            .map_err(ConfigApplyError::Timeout)?;
        match set_res {
            Ok(opts) => {
                if opts.is_empty() {
                    Ok(None)
                } else {
                    Ok(Some(opts.iter().map(acp_config_option_to_core).collect()))
                }
            }
            Err(err) if is_unsupported_method_error(&err) => {
                if target.config_id == "model" || target.is_model_hint {
                    self.run_session_rpc_timeout(
                        "set_session_model",
                        provider,
                        driver_scope_key,
                        driver,
                        driver_gen,
                        driver.set_session_model(session_id, target.value),
                    )
                    .await
                    .map_err(ConfigApplyError::Timeout)?
                    .map_err(|e| ConfigApplyError::Other(driver_err_to_engine(e)))?;
                    Ok(None)
                } else if target.config_id == "mode" || target.is_mode_hint {
                    self.run_session_rpc_timeout(
                        "set_session_mode",
                        provider,
                        driver_scope_key,
                        driver,
                        driver_gen,
                        driver.set_session_mode(session_id, target.value),
                    )
                    .await
                    .map_err(ConfigApplyError::Timeout)?
                    .map_err(|e| ConfigApplyError::Other(driver_err_to_engine(e)))?;
                    Ok(None)
                } else {
                    Err(ConfigApplyError::Other(EngineError::Protocol(format!(
                        "ACP config option `{}` not supported: {err}",
                        target.config_id
                    ))))
                }
            }
            Err(err) => Err(ConfigApplyError::Other(driver_err_to_engine(err))),
        }
    }

    pub(super) fn apply_config_update_to_state(
        &self,
        thread_id: &str,
        session_id: &str,
        target: &ConfigTarget<'_>,
        updated_opts: Option<Vec<AgentConfigOption>>,
    ) -> Result<AppliedConfigUpdate, EngineError> {
        let mut state = self.lock()?;
        let entry = state
            .active_acp_sessions
            .get_mut(thread_id)
            .filter(|e| e.session_id == session_id)
            .ok_or_else(|| EngineError::NotFound(format!("active ACP session for {thread_id}")))?;

        match updated_opts {
            Some(incoming) => {
                let (mut merged, next_legacy_model, next_legacy_mode) =
                    merge_updated_config_options(
                        &entry.config_options,
                        incoming,
                        entry.has_legacy_model,
                        entry.has_legacy_mode,
                    );
                entry.has_legacy_model = next_legacy_model;
                entry.has_legacy_mode = next_legacy_mode;
                for opt in &mut merged {
                    if opt.id == target.config_id && opt.current_value != target.value {
                        opt.current_value = target.value.to_string();
                    }
                }
                entry.config_options = merged;
            }
            None => {
                for opt in &mut entry.config_options {
                    if opt.id == target.config_id {
                        opt.current_value = target.value.to_string();
                    }
                }
            }
        }

        if target.config_id == "model" || target.is_model_hint {
            entry.model = Some(target.value.to_string());
        }
        if target.config_id == "mode" || target.is_mode_hint {
            entry.mode = Some(target.value.to_string());
        }
        if is_effort_key(target.config_id) || target.is_effort_hint {
            entry.effort = Some(target.value.to_string());
        }
        let (model, mode, effort) = extract_model_mode_effort_from_options(
            &entry.config_options,
            entry.model.clone(),
            entry.mode.clone(),
            entry.effort.clone(),
        );
        entry.model = model.clone();
        entry.mode = mode.clone();
        entry.effort = effort.clone();

        let snapshot = AgentOptionsSnapshot {
            thread_id: thread_id.to_string(),
            config_options: entry.config_options.clone(),
            available_commands: entry.available_commands.clone(),
        };
        Ok(AppliedConfigUpdate {
            snapshot,
            model,
            mode,
            effort,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn activate_session_for_thread(
        self: &Arc<Self>,
        provider: &Arc<AcpProviderRuntime>,
        driver: Arc<dyn AgentDriver>,
        driver_scope_key: &str,
        driver_gen: u64,
        supports_image_prompts: bool,
        tid: ThreadId,
        thread_id: &str,
        initial_leaf_id: NodeId,
        info: &AcpSessionInfo,
        events_rx: Option<mpsc::UnboundedReceiver<DriverEvent>>,
        seed: Option<ReplaySessionSeed>,
        emit_initial_meta: bool,
    ) -> Result<ActiveSessionHandle, EngineError> {
        let mut config_options = normalize_session_config_options(info);
        let has_legacy_model = !info
            .config_options
            .iter()
            .any(|o| o.id == "model" || o.category.as_deref() == Some("model"))
            && !info.available_models.is_empty();
        let has_legacy_mode = !info
            .config_options
            .iter()
            .any(|o| o.id == "mode" || o.category.as_deref() == Some("mode"))
            && !info.available_modes.is_empty();

        let seed = seed.unwrap_or_default();
        let mut next_legacy_model = has_legacy_model;
        let mut next_legacy_mode = has_legacy_mode;
        if !seed.config_options.is_empty() {
            let (merged, nlm, nlm_mode) = merge_updated_config_options(
                &config_options,
                seed.config_options,
                next_legacy_model,
                next_legacy_mode,
            );
            config_options = merged;
            next_legacy_model = nlm;
            next_legacy_mode = nlm_mode;
        }

        let (model, mode, effort) = extract_model_mode_effort_from_options(
            &config_options,
            seed.model.or_else(|| info.current_model_id.clone()),
            seed.mode.or_else(|| info.current_mode_id.clone()),
            seed.effort,
        );

        let info_commands: Vec<AgentSlashCommand> = info
            .available_commands
            .iter()
            .map(|c| AgentSlashCommand {
                name: c.name.clone(),
                description: c.description.clone(),
                arg_hint: c.arg_hint.clone(),
            })
            .collect();
        let acp_initial_commands = crate::skills_discovery::merge_available_commands(
            seed.available_commands,
            info_commands,
        );
        let commands_settled = !acp_initial_commands.is_empty();
        let workspace_cwd = self
            .storage
            .get_thread(&tid)
            .ok()
            .flatten()
            .map(|t| self.resolve_thread_cwd(&t))
            .or_else(|| Some(self.cwd.clone()));
        let provider_hint =
            (!provider.id.eq_ignore_ascii_case("default")).then(|| provider.id.clone());
        let discovered_commands = self
            .discover_local_commands(provider_hint, workspace_cwd)
            .await;
        let initial_commands = crate::skills_discovery::merge_available_commands(
            acp_initial_commands,
            discovered_commands,
        );

        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let handle = ActiveSessionHandle {
            session_id: info.session_id.clone(),
            driver_gen,
            supports_image_prompts,
            cmd_tx: cmd_tx.clone(),
        };

        // Insert ActiveAcpSession before subscribing and spawning the listener so
        // early buffered startup events from `grein-acp` never miss `get_mut(&thread_id)`.
        let mut desired_config: Vec<(String, String)> = {
            let mut state = self.lock()?;
            let mut merged = state
                .default_config
                .get(&provider.id)
                .cloned()
                .unwrap_or_default();
            if let Some(pending) = state.pending_thread_config.get(thread_id) {
                for (k, v) in pending {
                    merged.insert(k.clone(), v.clone());
                }
            }
            state.active_acp_sessions.insert(
                thread_id.to_string(),
                ActiveAcpSession {
                    provider_id: provider.id.clone(),
                    driver_scope_key: driver_scope_key.to_string(),
                    session_id: info.session_id.clone(),
                    driver_gen,
                    supports_image_prompts,
                    model: model.clone(),
                    mode: mode.clone(),
                    effort: effort.clone(),
                    config_options: config_options.clone(),
                    available_commands: initial_commands.clone(),
                    commands_settled,
                    has_legacy_model: next_legacy_model,
                    has_legacy_mode: next_legacy_mode,
                    pending_landmarks: Vec::new(),
                    plan_entries: seed.plan_entries.clone(),
                    context_usage: seed.context_usage,
                    cmd_tx,
                    commands_notify: Arc::new(tokio::sync::Notify::new()),
                    listener_handle: None,
                },
            );
            merged.into_iter().collect()
        };

        let mut partial_guard = PartialSessionGuard {
            runtime: Arc::clone(self),
            driver: Some(Arc::clone(&driver)),
            thread_id: thread_id.to_string(),
            session_id: info.session_id.clone(),
            driver_gen,
            armed: true,
        };

        let events_rx = events_rx.unwrap_or_else(|| driver.subscribe_session(&info.session_id));
        provider
            .subagent_observer
            .bind_thread_session(thread_id, &info.session_id, None);
        let listener_handle = spawn_session_listener_with_observer(
            Arc::clone(self),
            Arc::clone(&provider.subagent_observer),
            tid,
            thread_id.to_string(),
            info.session_id.clone(),
            Arc::clone(&driver),
            initial_leaf_id,
            events_rx,
            cmd_rx,
        );
        if let Ok(mut state) = self.lock() {
            if let Some(entry) = state
                .active_acp_sessions
                .get_mut(thread_id)
                .filter(|e| e.session_id == info.session_id && e.driver_gen == driver_gen)
            {
                entry.listener_handle = Some(listener_handle);
            } else {
                listener_handle.abort();
            }
        } else {
            listener_handle.abort();
        }

        desired_config.sort_by(|(a, _), (b, _)| {
            let rank = |k: &str| match k {
                "model" => 0,
                "mode" => 1,
                _ => 2,
            };
            rank(a).cmp(&rank(b)).then_with(|| a.cmp(b))
        });

        for (cfg_id, cfg_val) in desired_config {
            let (already_matches, is_model_hint, is_mode_hint, is_effort_hint) = {
                let state = self.lock()?;
                if let Some(entry) = state.active_acp_sessions.get(thread_id) {
                    let matching_opt = entry.config_options.iter().find(|o| o.id == cfg_id);
                    let current = matching_opt.map(|o| o.current_value.as_str()).or_else(|| {
                        if cfg_id == "model" {
                            entry.model.as_deref()
                        } else if cfg_id == "mode" {
                            entry.mode.as_deref()
                        } else if is_effort_key(&cfg_id) {
                            entry.effort.as_deref()
                        } else {
                            None
                        }
                    });
                    let is_model = matching_opt.is_some_and(is_model_option);
                    let is_mode = matching_opt.is_some_and(is_mode_option);
                    let is_effort =
                        matching_opt.is_some_and(is_effort_option) || is_effort_key(&cfg_id);
                    (
                        current == Some(cfg_val.as_str()),
                        is_model,
                        is_mode,
                        is_effort,
                    )
                } else {
                    (false, false, false, false)
                }
            };
            if already_matches {
                continue;
            }
            let target = ConfigTarget {
                config_id: &cfg_id,
                value: &cfg_val,
                is_model_hint,
                is_mode_hint,
                is_effort_hint,
            };
            match self
                .apply_config_to_driver(
                    provider,
                    driver_scope_key,
                    &driver,
                    driver_gen,
                    &info.session_id,
                    &target,
                )
                .await
            {
                Ok(updated_opts) => {
                    let _ = self.apply_config_update_to_state(
                        thread_id,
                        &info.session_id,
                        &target,
                        updated_opts,
                    );
                }
                Err(ConfigApplyError::Timeout(err)) => return Err(err),
                Err(ConfigApplyError::Other(_)) => {}
            }
        }

        if emit_initial_meta {
            self.emit_session_meta_snapshot(
                thread_id,
                Some(SessionMetaFallback {
                    model,
                    mode,
                    effort,
                    config_options,
                    available_commands: initial_commands,
                    plan_entries: seed.plan_entries,
                }),
            )?;
        }

        partial_guard.disarm();
        Ok(handle)
    }

    fn emit_session_meta_snapshot(
        &self,
        thread_id: &str,
        fallback: Option<SessionMetaFallback>,
    ) -> Result<(), EngineError> {
        let fb = fallback.unwrap_or_default();
        let (final_model, final_mode, final_effort, final_opts, final_cmds, final_plan) = {
            let state = self.lock()?;
            state
                .active_acp_sessions
                .get(thread_id)
                .map(|e| {
                    (
                        e.model.clone(),
                        e.mode.clone(),
                        e.effort.clone(),
                        e.config_options.clone(),
                        e.available_commands.clone(),
                        e.plan_entries.clone(),
                    )
                })
                .unwrap_or((
                    fb.model,
                    fb.mode,
                    fb.effort,
                    fb.config_options,
                    fb.available_commands,
                    fb.plan_entries,
                ))
        };
        if final_model.is_some() || final_mode.is_some() || final_effort.is_some() {
            self.emit_tui(EngineStreamEvent::AgentMetaUpdated {
                thread_id: thread_id.to_string(),
                model: final_model,
                mode: final_mode,
                effort: final_effort,
            });
        }
        if !final_opts.is_empty() {
            self.emit_tui(EngineStreamEvent::AgentConfigUpdated {
                thread_id: thread_id.to_string(),
                config_options: final_opts,
            });
        }
        if !final_cmds.is_empty() {
            self.emit_tui(EngineStreamEvent::AgentCommandsUpdated {
                thread_id: thread_id.to_string(),
                commands: final_cmds,
            });
        }
        if !final_plan.is_empty() {
            self.emit_tui(EngineStreamEvent::PlanUpdated {
                thread_id: thread_id.to_string(),
                entries: final_plan,
            });
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn ensure_acp_session_for_thread(
        self: &Arc<Self>,
        provider: &Arc<AcpProviderRuntime>,
        cfg: &AcpBackendConfig,
        driver_scope_key: &str,
        prepared: &PreparedSpawn,
        tid: ThreadId,
        thread_id: &str,
        initial_leaf_id: NodeId,
        exclude_node_id: Option<NodeId>,
        emit_initial_meta: bool,
    ) -> Result<(Arc<dyn AgentDriver>, ActiveSessionHandle), EngineError> {
        let (mut driver, mut driver_gen, mut caps) = provider
            .ensure_driver_with_caps(
                driver_scope_key,
                &prepared.spawn_config,
                self.driver_registry.next_generation_seq(),
            )
            .await?;

        self.reconcile_stale_scope_sessions(&provider.id, driver_scope_key, driver_gen, thread_id);
        let existing_handle = {
            let state = self.lock()?;
            state
                .active_acp_sessions
                .get(thread_id)
                .map(|existing| ActiveSessionHandle {
                    session_id: existing.session_id.clone(),
                    driver_gen: existing.driver_gen,
                    supports_image_prompts: existing.supports_image_prompts,
                    cmd_tx: existing.cmd_tx.clone(),
                })
        };
        if let Some(handle) = existing_handle {
            provider
                .subagent_observer
                .bind_thread_session(thread_id, &handle.session_id, None);
            if emit_initial_meta {
                self.emit_session_meta_snapshot(thread_id, None)?;
            }
            return Ok((driver, handle));
        }

        let mut payload = ContextCompiler::new("")
            .compile_thread_context(self.storage.as_ref(), tid)
            .map_err(storage_err)?;
        payload.trunk_path.retain(|n| !is_internal_root_node(n));
        if let Some(ex_id) = exclude_node_id {
            payload.branch_turns.retain(|n| n.id != ex_id);
        }
        let include_branch_turns = !payload.branch_turns.is_empty();
        let append = payload
            .build_acp_system_prompt_append(include_branch_turns, ACP_SYSTEM_PROMPT_MAX_CHARS);
        let append_opt = (!append.trim().is_empty()).then_some(append.as_str());

        let thread_opt = self.storage.get_thread(&tid).map_err(storage_err)?;
        let session_cwd = prepared.session_cwd.clone().unwrap_or_else(|| {
            thread_opt
                .as_ref()
                .map(|t| self.resolve_thread_cwd(t))
                .filter(|p| p.is_dir())
                .unwrap_or_else(|| cfg.cwd.clone())
        });

        let mut filtered_mcp =
            filter_supported_mcp_servers(&prepared.mcp_servers, caps.mcp_capabilities.as_ref());
        let session_options = match thread_opt.as_ref() {
            Some(thread) => {
                self.session_options_for_thread(provider, thread, &session_cwd)
                    .await
            }
            None => grein_acp::AcpSessionOptions::default(),
        };
        let previous_acp_sid = thread_opt
            .as_ref()
            .and_then(|t| t.acp_session_id.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let resumed_info = if caps.session_capabilities.resume {
            if let Some(prev_sid) = previous_acp_sid {
                match tokio::time::timeout(
                    self.session_rpc_timeout,
                    driver.resume_session_with_options(
                        prev_sid,
                        &session_cwd,
                        &filtered_mcp,
                        &session_options,
                    ),
                )
                .await
                {
                    Ok(Ok(info)) => {
                        if !info.session_id.is_empty() && info.session_id != prev_sid {
                            let _ = driver.alias_session(prev_sid, &info.session_id).await;
                        }
                        Some(info)
                    }
                    Ok(Err(err)) => {
                        if !driver.is_running() {
                            let msg = format_driver_failure(
                                "ACP resume_session failed",
                                &err,
                                driver.as_ref(),
                            );
                            let invalidated = provider
                                .invalidate_driver_if_dead(
                                    driver_scope_key,
                                    &driver,
                                    driver_gen,
                                    &self.state,
                                )
                                .await;
                            for tid in invalidated {
                                self.reconcile_parent_idle(&tid, true);
                            }
                            return Err(EngineError::Transport(msg));
                        }
                        tracing::debug!(
                            thread_id,
                            session_id = prev_sid,
                            error = %err,
                            "ACP resume_session failed on live driver; falling back to new_session"
                        );
                        if let Err(clear_err) =
                            self.storage.update_thread_acp_session_id(&tid, None)
                        {
                            tracing::warn!(
                                thread_id,
                                session_id = prev_sid,
                                error = %clear_err,
                                "failed to clear stale acp_session_id after resume failure"
                            );
                        }
                        None
                    }
                    Err(_elapsed) => {
                        tracing::warn!(
                            thread_id,
                            session_id = prev_sid,
                            timeout_ms = self.session_rpc_timeout.as_millis() as u64,
                            "ACP resume_session timed out; force-invalidating wedged driver and falling back to new_session"
                        );
                        if let Err(clear_err) =
                            self.storage.update_thread_acp_session_id(&tid, None)
                        {
                            tracing::warn!(
                                thread_id,
                                session_id = prev_sid,
                                error = %clear_err,
                                "failed to clear stale acp_session_id after resume timeout"
                            );
                        }
                        let invalidated = provider
                            .force_invalidate_driver(
                                driver_scope_key,
                                &driver,
                                driver_gen,
                                &self.state,
                            )
                            .await;
                        for tid in invalidated {
                            self.reconcile_parent_idle(&tid, true);
                        }
                        let (fresh_driver, fresh_gen, fresh_caps) = provider
                            .ensure_driver_with_caps(
                                driver_scope_key,
                                &prepared.spawn_config,
                                self.driver_registry.next_generation_seq(),
                            )
                            .await?;
                        driver = fresh_driver;
                        driver_gen = fresh_gen;
                        caps = fresh_caps;
                        filtered_mcp = filter_supported_mcp_servers(
                            &prepared.mcp_servers,
                            caps.mcp_capabilities.as_ref(),
                        );
                        None
                    }
                }
            } else {
                None
            }
        } else {
            None
        };

        let info = match resumed_info {
            Some(info) => info,
            None => {
                let new_res = self
                    .run_session_rpc_timeout(
                        "new_session",
                        provider,
                        driver_scope_key,
                        &driver,
                        driver_gen,
                        driver.new_session_with_options(
                            &session_cwd,
                            append_opt,
                            &filtered_mcp,
                            &session_options,
                        ),
                    )
                    .await?;
                match new_res {
                    Ok(info) => info,
                    Err(err) => {
                        let msg =
                            format_driver_failure("ACP new_session failed", &err, driver.as_ref());
                        let invalidated = provider
                            .invalidate_driver_if_dead(
                                driver_scope_key,
                                &driver,
                                driver_gen,
                                &self.state,
                            )
                            .await;
                        for tid in invalidated {
                            self.reconcile_parent_idle(&tid, true);
                        }
                        return Err(EngineError::Transport(msg));
                    }
                }
            }
        };

        let handle = self
            .activate_session_for_thread(
                provider,
                Arc::clone(&driver),
                driver_scope_key,
                driver_gen,
                caps.supports_image_prompts,
                tid,
                thread_id,
                initial_leaf_id,
                &info,
                None,
                None,
                emit_initial_meta,
            )
            .await?;
        self.storage
            .update_thread_acp_session_id(&tid, Some(&handle.session_id))
            .map_err(storage_err)?;
        provider.subagent_observer.bind_thread_session(
            thread_id,
            &handle.session_id,
            Some(&session_cwd.to_string_lossy()),
        );

        Ok((driver, handle))
    }

    pub(super) fn agent_options_snapshot(
        &self,
        thread_id: &str,
    ) -> Result<AgentOptionsSnapshot, EngineError> {
        let state = self.lock()?;
        Ok(match state.active_acp_sessions.get(thread_id) {
            Some(s) => AgentOptionsSnapshot {
                thread_id: thread_id.to_string(),
                config_options: s.config_options.clone(),
                available_commands: s.available_commands.clone(),
            },
            None => AgentOptionsSnapshot {
                thread_id: thread_id.to_string(),
                config_options: Vec::new(),
                available_commands: Vec::new(),
            },
        })
    }

    pub(super) async fn agent_options_snapshot_with_discovery(
        &self,
        thread_id: &str,
        provider_hint: Option<String>,
        workspace_cwd: Option<std::path::PathBuf>,
    ) -> Result<AgentOptionsSnapshot, EngineError> {
        let mut snapshot = self.agent_options_snapshot(thread_id)?;
        let discovered = self
            .discover_local_commands(provider_hint, workspace_cwd)
            .await;
        if !discovered.is_empty() {
            snapshot.available_commands = crate::skills_discovery::merge_available_commands(
                snapshot.available_commands,
                discovered,
            );
        }
        Ok(snapshot)
    }

    pub(super) fn prune_pending_permissions_locked(
        state: &mut EngineState,
        thread_id: Option<&str>,
        session_id: Option<&str>,
    ) {
        state.pending_permissions.retain(|_, rec| {
            thread_id != Some(rec.thread_id.as_str()) && session_id != Some(rec.session_id.as_str())
        });
    }

    pub(super) async fn reset_thread_acp_session(
        &self,
        tid: ThreadId,
        thread_id: &str,
    ) -> Result<(), EngineError> {
        self.storage
            .update_thread_acp_session_id(&tid, None)
            .map_err(storage_err)?;
        let (old_session, drained_perms) = {
            let mut state = self.lock()?;
            let removed = state.active_acp_sessions.remove(thread_id).map(|s| {
                (
                    s.session_id.clone(),
                    s.driver_gen,
                    s.provider_id.clone(),
                    s.driver_scope_key.clone(),
                )
            });
            let removed_sid = removed.as_ref().map(|(sid, _, _, _)| sid.as_str());
            let drained = super::listener_meta::drain_pending_permissions_for_thread(
                &mut state,
                thread_id,
                removed_sid,
            );
            (removed, drained)
        };
        if let Some(task) =
            super::listener_meta::cancel_drained_permissions(self, thread_id, drained_perms)
        {
            if let Err(err) = task.await {
                tracing::warn!(
                    thread_id,
                    error = %err,
                    "permission cancel task failed during reset_thread_acp_session"
                );
            }
        }
        if let Some((session_id, driver_gen, provider_id, driver_scope_key)) = old_session {
            if let Some(provider) = self.driver_registry.get(&provider_id) {
                let _ = provider
                    .close_session_if_running(&driver_scope_key, &session_id, driver_gen)
                    .await;
            }
        }
        self.clear_thread_subagents_from_all_observers(thread_id);
        Ok(())
    }
}
