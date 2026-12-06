use std::sync::Arc;

use grein_acp::{filter_supported_mcp_servers, AcpSessionInfo, AgentDriver, DriverEvent};
use grein_core::model::{NodeId, ThreadId, ThreadKind};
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
    normalize_session_config_options, parse_typed_id, storage_err, AcpBackendConfig,
    AgentMetaEntry, EngineError, ACP_SYSTEM_PROMPT_MAX_CHARS,
};
use super::listener::spawn_session_listener_with_observer;
use super::providers::AcpProviderRuntime;
use super::{
    ActiveAcpSession, ActiveSessionHandle, ConfigTarget, EngineRuntime, InProcessEngine,
};

pub(super) struct AppliedConfigUpdate {
    pub(super) snapshot: AgentOptionsSnapshot,
    pub(super) model: Option<String>,
    pub(super) mode: Option<String>,
    pub(super) effort: Option<String>,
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

impl EngineRuntime {

    pub(super) async fn apply_config_to_driver(
        driver: &dyn AgentDriver,
        session_id: &str,
        target: &ConfigTarget<'_>,
    ) -> Result<Option<Vec<AgentConfigOption>>, EngineError> {
        match driver
            .set_config_option(session_id, target.config_id, target.value)
            .await
        {
            Ok(opts) => {
                if opts.is_empty() {
                    Ok(None)
                } else {
                    Ok(Some(opts.iter().map(acp_config_option_to_core).collect()))
                }
            }
            Err(err) if is_unsupported_method_error(&err) => {
                if target.config_id == "model" || target.is_model_hint {
                    driver
                        .set_session_model(session_id, target.value)
                        .await
                        .map_err(driver_err_to_engine)?;
                    Ok(None)
                } else if target.config_id == "mode" || target.is_mode_hint {
                    driver
                        .set_session_mode(session_id, target.value)
                        .await
                        .map_err(driver_err_to_engine)?;
                    Ok(None)
                } else {
                    Err(EngineError::Protocol(format!(
                        "ACP config option `{}` not supported: {err}",
                        target.config_id
                    )))
                }
            }
            Err(err) => Err(driver_err_to_engine(err)),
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
                let (mut merged, next_legacy_model, next_legacy_mode) = merge_updated_config_options(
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
                    available_commands: seed.available_commands.clone(),
                    has_legacy_model: next_legacy_model,
                    has_legacy_mode: next_legacy_mode,
                    pending_landmarks: Vec::new(),
                    plan_entries: seed.plan_entries.clone(),
                    context_usage: seed.context_usage,
                    cmd_tx,
                    listener_handle: None,
                },
            );
            merged.into_iter().collect()
        };

        let events_rx = events_rx.unwrap_or_else(|| driver.subscribe_session(&info.session_id));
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
                    (current == Some(cfg_val.as_str()), is_model, is_mode, is_effort)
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
            if let Ok(updated_opts) =
                Self::apply_config_to_driver(driver.as_ref(), &info.session_id, &target).await
            {
                let _ = self.apply_config_update_to_state(
                    thread_id,
                    &info.session_id,
                    &target,
                    updated_opts,
                );
            }
        }

        if emit_initial_meta {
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
                        model,
                        mode,
                        effort,
                        config_options,
                        seed.available_commands,
                        seed.plan_entries,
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
        }

        Ok(handle)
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
        let (driver, driver_gen, caps) = provider
            .ensure_driver_with_caps(driver_scope_key, &prepared.spawn_config, &self.driver_gen_seq)
            .await?;

        {
            let mut state = self.lock()?;
            let stale = state.active_acp_sessions.get(thread_id).is_some_and(|s| {
                s.provider_id != provider.id
                    || s.driver_scope_key != driver_scope_key
                    || s.driver_gen != driver_gen
                    || s.cmd_tx.is_closed()
            });
            if stale {
                state.active_acp_sessions.remove(thread_id);
            }
            if let Some(existing) = state.active_acp_sessions.get(thread_id) {
                return Ok((
                    driver,
                    ActiveSessionHandle {
                        session_id: existing.session_id.clone(),
                        driver_gen: existing.driver_gen,
                        supports_image_prompts: existing.supports_image_prompts,
                        cmd_tx: existing.cmd_tx.clone(),
                    },
                ));
            }
        }

        let mut payload = ContextCompiler::new("")
            .compile_thread_context(self.storage.as_ref(), tid)
            .map_err(storage_err)?;
        payload.trunk_path.retain(|n| !is_internal_root_node(n));
        if let Some(ex_id) = exclude_node_id {
            payload.branch_turns.retain(|n| n.id != ex_id);
        }
        let include_branch_turns = !payload.branch_turns.is_empty();
        let append =
            payload.build_acp_system_prompt_append(include_branch_turns, ACP_SYSTEM_PROMPT_MAX_CHARS);
        let append_opt = (!append.trim().is_empty()).then_some(append.as_str());

        let thread_opt = self.storage.get_thread(&tid).map_err(storage_err)?;
        let session_cwd = thread_opt
            .as_ref()
            .map(|t| self.resolve_thread_cwd(t))
            .filter(|p| p.is_dir())
            .unwrap_or_else(|| cfg.cwd.clone());

        let filtered_mcp =
            filter_supported_mcp_servers(&prepared.mcp_servers, caps.mcp_capabilities.as_ref());
        let previous_acp_sid = thread_opt
            .as_ref()
            .and_then(|t| t.acp_session_id.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let resumed_info = if caps.session_capabilities.resume {
            if let Some(prev_sid) = previous_acp_sid {
                match driver
                    .resume_session(prev_sid, &session_cwd, &filtered_mcp)
                    .await
                {
                    Ok(info) => Some(info),
                    Err(err) => {
                        if !driver.is_running() {
                            let msg = format_driver_failure(
                                "ACP resume_session failed",
                                &err,
                                driver.as_ref(),
                            );
                            provider
                                .invalidate_driver_if_dead(
                                    driver_scope_key,
                                    &driver,
                                    driver_gen,
                                    &self.state,
                                )
                                .await;
                            return Err(EngineError::Transport(msg));
                        }
                        tracing::debug!(
                            thread_id,
                            session_id = prev_sid,
                            error = %err,
                            "ACP resume_session failed on live driver; falling back to new_session"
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
            None => match driver
                .new_session_with_mcp(&session_cwd, append_opt, &filtered_mcp)
                .await
            {
                Ok(info) => info,
                Err(err) => {
                    let msg = format_driver_failure("ACP new_session failed", &err, driver.as_ref());
                    provider
                        .invalidate_driver_if_dead(
                            driver_scope_key,
                            &driver,
                            driver_gen,
                            &self.state,
                        )
                        .await;
                    return Err(EngineError::Transport(msg));
                }
            },
        };

        self.storage
            .update_thread_acp_session_id(&tid, Some(&info.session_id))
            .map_err(storage_err)?;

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

    pub(super) fn prune_pending_permissions_locked(
        state: &mut super::EngineState,
        thread_id: Option<&str>,
        session_id: Option<&str>,
    ) {
        state.pending_permissions.retain(|_, rec| {
            thread_id != Some(rec.thread_id.as_str())
                && session_id != Some(rec.session_id.as_str())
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
        let old_session = {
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
            Self::prune_pending_permissions_locked(&mut state, Some(thread_id), removed_sid);
            removed
        };
        if let Some((session_id, driver_gen, provider_id, driver_scope_key)) = old_session {
            if let Some(provider) = self.providers.get(&provider_id) {
                provider
                    .close_session_if_running(&driver_scope_key, &session_id, driver_gen)
                    .await;
            }
        }
        Ok(())
    }
}

impl InProcessEngine {
    pub(super) async fn agent_metadata_impl(&self) -> Result<Vec<AgentMetaEntry>, EngineError> {
        let state = self.runtime.lock()?;
        Ok(state
            .active_acp_sessions
            .iter()
            .map(|(thread_id, s)| AgentMetaEntry {
                thread_id: thread_id.clone(),
                model: s.model.clone(),
                mode: s.mode.clone(),
                effort: s.effort.clone(),
                config_options: s.config_options.clone(),
                available_commands: s.available_commands.clone(),
                plan_entries: s.plan_entries.clone(),
                context_usage: s.context_usage,
            })
            .collect())
    }

    pub(super) async fn agent_options_impl(
        &self,
        thread_id: &str,
    ) -> Result<AgentOptionsSnapshot, EngineError> {
        let tid: ThreadId = parse_typed_id(thread_id)
            .ok_or_else(|| EngineError::NotFound(format!("thread {thread_id}")))?;
        let thread = self
            .runtime
            .storage
            .get_thread(&tid)
            .map_err(storage_err)?
            .ok_or_else(|| EngineError::NotFound(format!("thread {thread_id}")))?;
        if thread.kind != ThreadKind::Agent {
            return Ok(AgentOptionsSnapshot {
                thread_id: thread_id.to_string(),
                config_options: Vec::new(),
                available_commands: Vec::new(),
            });
        }

        let provider_opt = self
            .runtime
            .resolve_runtime_for_thread(&thread)?
            .filter(|provider| provider.acp_config(&self.runtime.cwd).is_some());
        let Some(provider) = provider_opt else {
            return self.runtime.agent_options_snapshot(thread_id);
        };

        let driver_scope_key = self.runtime.driver_scope_key_for_thread(&thread);
        if let Some((_, current_gen)) = provider
            .current_driver_if_running(&driver_scope_key, &self.runtime.state)
            .await
        {
            let state = self.runtime.lock()?;
            if let Some(s) = state.active_acp_sessions.get(thread_id) {
                if s.provider_id == provider.id
                    && s.driver_scope_key == driver_scope_key
                    && s.driver_gen == current_gen
                    && !s.cmd_tx.is_closed()
                {
                    return Ok(AgentOptionsSnapshot {
                        thread_id: thread_id.to_string(),
                        config_options: s.config_options.clone(),
                        available_commands: s.available_commands.clone(),
                    });
                }
            }
        }

        let turn_mutex = {
            let mut state = self.runtime.lock()?;
            Arc::clone(
                state
                    .thread_turn_locks
                    .entry(thread_id.to_string())
                    .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
            )
        };
        let Ok(_turn_guard) = turn_mutex.try_lock_owned() else {
            return self.runtime.agent_options_snapshot(thread_id);
        };
        let fresh_thread = self
            .runtime
            .storage
            .get_thread(&tid)
            .map_err(storage_err)?
            .ok_or_else(|| EngineError::NotFound(format!("thread {thread_id}")))?;
        let Some((fresh_provider, fresh_cfg)) = self
            .runtime
            .resolve_runtime_for_thread(&fresh_thread)?
            .and_then(|p| p.acp_config(&self.runtime.cwd).map(|c| (p, c)))
        else {
            return self.runtime.agent_options_snapshot(thread_id);
        };
        let (fresh_scope_key, prepared) = self
            .runtime
            .prepare_profile_spawn_for_thread(&fresh_thread, &fresh_cfg)
            .await?;

        self.runtime
            .ensure_acp_session_for_thread(
                &fresh_provider,
                &fresh_cfg,
                &fresh_scope_key,
                &prepared,
                tid,
                thread_id,
                fresh_thread.active_leaf_id,
                None,
                true,
            )
            .await?;

        let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(200);
        loop {
            let done = {
                let state = self.runtime.lock()?;
                state
                    .active_acp_sessions
                    .get(thread_id)
                    .is_none_or(|s| !s.available_commands.is_empty() || s.cmd_tx.is_closed())
            };
            if done || tokio::time::Instant::now() >= deadline {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(15)).await;
        }

        self.runtime.agent_options_snapshot(thread_id)
    }

    pub(super) async fn set_agent_config_impl(
        &self,
        thread_id: &str,
        config_id: &str,
        value: &str,
        set_default: bool,
    ) -> Result<AgentOptionsSnapshot, EngineError> {
        if config_id.trim().is_empty() || value.trim().is_empty() {
            return Err(EngineError::InvalidParams(
                "config_id and value must not be empty".to_string(),
            ));
        }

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
                "cannot set agent config on a {} thread",
                thread.kind
            )));
        }

        let provider = self
            .runtime
            .resolve_runtime_for_thread(&thread)?
            .filter(|p| p.acp_config(&self.runtime.cwd).is_some())
            .ok_or_else(|| EngineError::Transport("no ACP agent configured".to_string()))?;

        let driver_scope_key = self.runtime.driver_scope_key_for_thread(&thread);
        let existing = if let Some((driver, current_gen)) = provider
            .current_driver_if_running(&driver_scope_key, &self.runtime.state)
            .await
        {
            let state = self.runtime.lock()?;
            state
                .active_acp_sessions
                .get(thread_id)
                .filter(|s| {
                    s.provider_id == provider.id
                        && s.driver_scope_key == driver_scope_key
                        && s.driver_gen == current_gen
                        && !s.cmd_tx.is_closed()
                })
                .map(|s| {
                    let opt = s.config_options.iter().find(|o| o.id == config_id);
                    (
                        provider.id.clone(),
                        driver,
                        s.session_id.clone(),
                        opt.is_some_and(is_model_option),
                        opt.is_some_and(is_mode_option),
                        opt.is_some_and(is_effort_option) || is_effort_key(config_id),
                    )
                })
        } else {
            None
        };

        let (
            resolved_provider_id,
            driver,
            session_id,
            is_model_hint,
            is_mode_hint,
            is_effort_hint,
        ) = match existing {
            Some(found) => found,
            None => {
                let _turn_guard = self.runtime.acquire_thread_turn_lock(thread_id).await?;
                let fresh_thread = self
                    .runtime
                    .storage
                    .get_thread(&tid)
                    .map_err(storage_err)?
                    .ok_or_else(|| EngineError::NotFound(format!("thread {thread_id}")))?;
                let (fresh_provider, fresh_cfg) = self
                    .runtime
                    .resolve_runtime_for_thread(&fresh_thread)?
                    .and_then(|p| p.acp_config(&self.runtime.cwd).map(|c| (p, c)))
                    .ok_or_else(|| {
                        EngineError::Transport("no ACP agent configured".to_string())
                    })?;
                let (fresh_scope_key, prepared) = self
                    .runtime
                    .prepare_profile_spawn_for_thread(&fresh_thread, &fresh_cfg)
                    .await?;
                let (driver, handle) = self
                    .runtime
                    .ensure_acp_session_for_thread(
                        &fresh_provider,
                        &fresh_cfg,
                        &fresh_scope_key,
                        &prepared,
                        tid,
                        thread_id,
                        fresh_thread.active_leaf_id,
                        None,
                        true,
                    )
                    .await?;
                let state = self.runtime.lock()?;
                let opt = state
                    .active_acp_sessions
                    .get(thread_id)
                    .and_then(|s| s.config_options.iter().find(|o| o.id == config_id));
                (
                    fresh_provider.id.clone(),
                    driver,
                    handle.session_id,
                    opt.is_some_and(is_model_option),
                    opt.is_some_and(is_mode_option),
                    opt.is_some_and(is_effort_option) || is_effort_key(config_id),
                )
            }
        };

        let target = ConfigTarget {
            config_id,
            value,
            is_model_hint,
            is_mode_hint,
            is_effort_hint,
        };
        let updated_opts =
            EngineRuntime::apply_config_to_driver(driver.as_ref(), &session_id, &target).await?;

        let AppliedConfigUpdate {
            snapshot,
            model,
            mode,
            effort,
        } = self.runtime.apply_config_update_to_state(
            thread_id,
            &session_id,
            &target,
            updated_opts,
        )?;

        {
            let mut state = self.runtime.lock()?;
            state
                .pending_thread_config
                .entry(thread_id.to_string())
                .or_default()
                .insert(config_id.to_string(), value.to_string());
            if set_default {
                state
                    .default_config
                    .entry(resolved_provider_id)
                    .or_default()
                    .insert(config_id.to_string(), value.to_string());
            }
        }

        self.runtime.emit_tui(EngineStreamEvent::AgentConfigUpdated {
            thread_id: thread_id.to_string(),
            config_options: snapshot.config_options.clone(),
        });
        self.runtime.emit_tui(EngineStreamEvent::AgentMetaUpdated {
            thread_id: thread_id.to_string(),
            model,
            mode,
            effort,
        });

        Ok(snapshot)
    }
}
