use std::path::PathBuf;
use std::sync::Arc;

use grein_core::model::{ThreadId, ThreadKind};
use grein_core::port::dto::{
    AgentMetaEntry, AgentOptionsSnapshot, AgentProviderInfo, EngineStreamEvent,
};

use super::super::types::{
    is_effort_key, is_effort_option, is_mode_option, is_model_option, parse_typed_id, storage_err,
    EngineError,
};
use super::acp_session::{AppliedConfigUpdate, ConfigApplyError};
use super::agent_turn_service::AgentTurnService;
use super::{ConfigTarget, StartupCancelGuard};

impl AgentTurnService {
    pub(super) async fn agent_metadata(&self) -> Result<Vec<AgentMetaEntry>, EngineError> {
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

    pub(super) async fn agent_options(
        &self,
        thread_id: &str,
    ) -> Result<AgentOptionsSnapshot, EngineError> {
        let tid: ThreadId = parse_typed_id(thread_id)
            .ok_or_else(|| EngineError::NotFound(format!("thread {thread_id}")))?;
        let canonical_id = tid.0.to_string();
        let thread_id = canonical_id.as_str();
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

        let thread_cwd = Some(self.runtime.resolve_thread_cwd(&thread));
        let provider_opt = self
            .runtime
            .driver_registry
            .resolve_runtime_for_thread(&thread, self.runtime.prefs.as_ref())?
            .filter(|provider| provider.acp_config(&self.runtime.cwd).is_some());
        let Some(provider) = provider_opt else {
            let hint = thread
                .agent_provider
                .clone()
                .filter(|p| !p.trim().is_empty() && !p.eq_ignore_ascii_case("default"));
            return self
                .runtime
                .agent_options_snapshot_with_discovery(thread_id, hint, thread_cwd)
                .await;
        };

        let provider_hint =
            (!provider.id.eq_ignore_ascii_case("default")).then(|| provider.id.clone());
        let driver_scope_key = self.runtime.driver_scope_key_for_thread(&thread);
        let (running_driver, evicted_threads) = provider
            .current_driver_if_running(&driver_scope_key, &self.runtime.state)
            .await;
        for evicted_tid in evicted_threads {
            self.runtime.reconcile_parent_idle(&evicted_tid, true);
        }
        if let Some((_, current_gen)) = running_driver {
            let has_live_session = {
                let state = self.runtime.lock()?;
                state.active_acp_sessions.get(thread_id).is_some_and(|s| {
                    s.provider_id == provider.id
                        && s.driver_scope_key == driver_scope_key
                        && s.driver_gen == current_gen
                        && !s.cmd_tx.is_closed()
                })
            };
            if has_live_session {
                let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(1000);
                self.wait_for_available_commands(thread_id, deadline)
                    .await?;
                return self.runtime.agent_options_snapshot(thread_id);
            }
        }

        let Some(turn_guard) = self.runtime.thread_locks.try_acquire(thread_id)? else {
            return self
                .fallback_agent_options_while_busy(thread_id, provider_hint, thread_cwd)
                .await;
        };
        let setup_outcome = {
            let _turn_guard = turn_guard;
            let preempt =
                StartupCancelGuard::new_options_preempt(Arc::clone(&self.runtime), thread_id);
            let fresh_thread = self
                .runtime
                .storage
                .get_thread(&tid)
                .map_err(storage_err)?
                .ok_or_else(|| EngineError::NotFound(format!("thread {thread_id}")))?;
            let resolved_provider = self
                .runtime
                .driver_registry
                .resolve_runtime_for_thread(&fresh_thread, self.runtime.prefs.as_ref())?
                .and_then(|p| p.acp_config(&self.runtime.cwd).map(|c| (p, c)));
            let Some((fresh_provider, fresh_cfg)) = resolved_provider else {
                let fresh_cwd = Some(self.runtime.resolve_thread_cwd(&fresh_thread));
                let hint = fresh_thread
                    .agent_provider
                    .clone()
                    .filter(|p| !p.trim().is_empty() && !p.eq_ignore_ascii_case("default"));
                drop(preempt);
                drop(_turn_guard);
                return self
                    .runtime
                    .agent_options_snapshot_with_discovery(thread_id, hint, fresh_cwd)
                    .await;
            };
            let prepared_opt = tokio::select! {
                biased;
                _ = preempt.cancelled() => None,
                res = self.runtime.prepare_profile_spawn_for_thread(&fresh_thread, &fresh_cfg) => Some(res?),
            };
            match prepared_opt {
                None => true,
                Some((fresh_scope_key, prepared)) => {
                    tokio::select! {
                        biased;
                        _ = preempt.cancelled() => true,
                        res = self.runtime.ensure_acp_session_for_thread(
                            &fresh_provider,
                            &fresh_cfg,
                            &fresh_scope_key,
                            &prepared,
                            tid,
                            thread_id,
                            fresh_thread.active_leaf_id,
                            None,
                            true,
                        ) => {
                            res?;
                            false
                        }
                    }
                }
            }
        };
        if setup_outcome {
            return self
                .fallback_agent_options_while_busy(thread_id, provider_hint, thread_cwd)
                .await;
        }

        let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(1000);
        self.wait_for_available_commands(thread_id, deadline)
            .await?;

        self.runtime.agent_options_snapshot(thread_id)
    }

    async fn fallback_agent_options_while_busy(
        &self,
        thread_id: &str,
        provider_hint: Option<String>,
        thread_cwd: Option<PathBuf>,
    ) -> Result<AgentOptionsSnapshot, EngineError> {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(250);
        let mut found_session = false;
        loop {
            let has_session = {
                let state = self.runtime.lock()?;
                state
                    .active_acp_sessions
                    .get(thread_id)
                    .is_some_and(|s| !s.cmd_tx.is_closed())
            };
            if has_session {
                found_session = true;
                self.wait_for_available_commands(thread_id, deadline)
                    .await?;
                break;
            }
            if tokio::time::Instant::now() >= deadline {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        if found_session {
            return self.runtime.agent_options_snapshot(thread_id);
        }
        self.runtime
            .agent_options_snapshot_with_discovery(thread_id, provider_hint, thread_cwd)
            .await
    }

    async fn wait_for_available_commands(
        &self,
        thread_id: &str,
        deadline: tokio::time::Instant,
    ) -> Result<(), EngineError> {
        loop {
            let (done, notify_opt) = {
                let state = self.runtime.lock()?;
                match state.active_acp_sessions.get(thread_id) {
                    Some(s) if !s.commands_settled && !s.cmd_tx.is_closed() => {
                        (false, Some(std::sync::Arc::clone(&s.commands_notify)))
                    }
                    _ => (true, None),
                }
            };
            if done {
                break;
            }
            let Some(notify) = notify_opt else {
                break;
            };
            let notified = notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let still_waiting = {
                let state = self.runtime.lock()?;
                state
                    .active_acp_sessions
                    .get(thread_id)
                    .is_some_and(|s| !s.commands_settled && !s.cmd_tx.is_closed())
            };
            if !still_waiting {
                break;
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                if let Ok(mut state) = self.runtime.lock() {
                    if let Some(s) = state.active_acp_sessions.get_mut(thread_id) {
                        s.commands_settled = true;
                    }
                }
                break;
            }
        }
        Ok(())
    }

    pub(super) async fn set_agent_config(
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
        let canonical_id = tid.0.to_string();
        let thread_id = canonical_id.as_str();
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

        let _ = self.runtime.options_preempts.trigger(thread_id);
        let _turn_guard = self.runtime.acquire_thread_turn_lock(thread_id).await?;
        let thread = self
            .runtime
            .storage
            .get_thread(&tid)
            .map_err(storage_err)?
            .ok_or_else(|| EngineError::NotFound(format!("thread {thread_id}")))?;
        let provider = self
            .runtime
            .driver_registry
            .resolve_runtime_for_thread(&thread, self.runtime.prefs.as_ref())?
            .filter(|p| p.acp_config(&self.runtime.cwd).is_some())
            .ok_or_else(|| EngineError::Transport("no ACP agent configured".to_string()))?;

        let driver_scope_key = self.runtime.driver_scope_key_for_thread(&thread);
        let (running_driver, evicted_threads) = provider
            .current_driver_if_running(&driver_scope_key, &self.runtime.state)
            .await;
        for evicted_tid in evicted_threads {
            self.runtime.reconcile_parent_idle(&evicted_tid, true);
        }
        let existing = if let Some((driver, current_gen)) = running_driver {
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
                        std::sync::Arc::clone(&provider),
                        driver_scope_key.clone(),
                        current_gen,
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
            resolved_provider,
            resolved_scope_key,
            resolved_driver_gen,
            driver,
            session_id,
            is_model_hint,
            is_mode_hint,
            is_effort_hint,
        ) = match existing {
            Some(found) => found,
            None => {
                let (fresh_provider, fresh_cfg) = self
                    .runtime
                    .driver_registry
                    .resolve_runtime_for_thread(&thread, self.runtime.prefs.as_ref())?
                    .and_then(|p| p.acp_config(&self.runtime.cwd).map(|c| (p, c)))
                    .ok_or_else(|| EngineError::Transport("no ACP agent configured".to_string()))?;
                let (fresh_scope_key, prepared) = self
                    .runtime
                    .prepare_profile_spawn_for_thread(&thread, &fresh_cfg)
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
                        thread.active_leaf_id,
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
                    fresh_provider,
                    fresh_scope_key,
                    handle.driver_gen,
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
        let updated_opts = self
            .runtime
            .apply_config_to_driver(
                &resolved_provider,
                &resolved_scope_key,
                &driver,
                resolved_driver_gen,
                &session_id,
                &target,
            )
            .await
            .map_err(ConfigApplyError::into_engine_error)?;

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
                    .entry(resolved_provider.id.clone())
                    .or_default()
                    .insert(config_id.to_string(), value.to_string());
            }
        }

        self.runtime
            .emit_tui(EngineStreamEvent::AgentConfigUpdated {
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

    pub(super) async fn list_agent_providers(&self) -> Result<Vec<AgentProviderInfo>, EngineError> {
        let default_id = self
            .runtime
            .driver_registry
            .effective_display_default_id(self.runtime.prefs.as_ref());
        let mut out: Vec<AgentProviderInfo> = self
            .runtime
            .driver_registry
            .provider_order
            .iter()
            .filter_map(|id| self.runtime.driver_registry.get(id))
            .map(|p| {
                let is_default = default_id.as_deref() == Some(p.id.as_str());
                p.to_info(is_default)
            })
            .collect();
        out.sort_by_key(|p| !p.is_default);
        Ok(out)
    }

    pub(super) async fn switch_thread_provider(
        &self,
        thread_id: &str,
        provider: &str,
    ) -> Result<String, EngineError> {
        let tid: ThreadId = parse_typed_id(thread_id)
            .ok_or_else(|| EngineError::NotFound(format!("thread {thread_id}")))?;
        let canonical_id = tid.0.to_string();
        let thread_id = canonical_id.as_str();
        let initial_thread = self
            .runtime
            .storage
            .get_thread(&tid)
            .map_err(storage_err)?
            .ok_or_else(|| EngineError::NotFound(format!("thread {thread_id}")))?;
        if initial_thread.kind != ThreadKind::Agent {
            return Err(EngineError::InvalidParams(format!(
                "cannot switch agent provider on a {} thread",
                initial_thread.kind
            )));
        }

        let target = self
            .runtime
            .driver_registry
            .require_available_provider(provider)?;
        let _ = self.runtime.options_preempts.trigger(thread_id);
        let _turn_guard = self.runtime.acquire_thread_turn_lock(thread_id).await?;
        let fresh_thread = self
            .runtime
            .storage
            .get_thread(&tid)
            .map_err(storage_err)?
            .ok_or_else(|| EngineError::NotFound(format!("thread {thread_id}")))?;

        let provider_changed = fresh_thread.agent_provider.as_deref() != Some(target.id.as_str());
        let active_mismatched = {
            let state = self.runtime.lock()?;
            state
                .active_acp_sessions
                .get(thread_id)
                .is_some_and(|s| s.provider_id != target.id)
        };

        self.runtime
            .storage
            .update_thread_agent_provider(&tid, Some(&target.id))
            .map_err(storage_err)?;

        if provider_changed {
            let mut state = self.runtime.lock()?;
            state.pending_thread_config.remove(thread_id);
        }

        if provider_changed || active_mismatched {
            self.runtime
                .reset_thread_acp_session(tid, thread_id)
                .await?;
            self.runtime.emit_tui(EngineStreamEvent::AgentMetaUpdated {
                thread_id: thread_id.to_string(),
                model: None,
                mode: None,
                effort: None,
            });
            self.runtime
                .emit_tui(EngineStreamEvent::AgentConfigUpdated {
                    thread_id: thread_id.to_string(),
                    config_options: Vec::new(),
                });
            self.runtime
                .emit_tui(EngineStreamEvent::AgentCommandsUpdated {
                    thread_id: thread_id.to_string(),
                    commands: Vec::new(),
                });
        }

        let meta = self.runtime.compute_thread_metadata_async().await?;
        self.runtime
            .emit_tui(EngineStreamEvent::ThreadMetadataUpdated { meta });

        Ok(target.id.clone())
    }
}
