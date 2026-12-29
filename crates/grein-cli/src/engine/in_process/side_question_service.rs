use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use grein_acp::{AcpSpawnConfig, AgentDriver, DriverEvent};
use grein_core::model::{Thread, ThreadId, ThreadKind};
use grein_core::port::dto::{
    EngineStreamEvent, SideQuestionContextMode, SideQuestionDispatchResult,
};
use grein_core::sync::ContextCompiler;
use tokio::sync::{mpsc, Notify};

use super::super::types::{
    driver_err_to_engine, format_driver_failure, is_internal_root_node, parse_typed_id,
    storage_err, AcpBackendConfig, EngineError, ACP_SYSTEM_PROMPT_MAX_CHARS, CLOSE_SESSION_TIMEOUT,
};
use super::providers::AcpProviderRuntime;
use super::EngineRuntime;

struct SideQuestionTurnCancel {
    cancelled: AtomicBool,
    notify: Notify,
}

impl SideQuestionTurnCancel {
    fn new() -> Self {
        Self {
            cancelled: AtomicBool::new(false),
            notify: Notify::new(),
        }
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
    }

    fn notified(&self) -> tokio::sync::futures::Notified<'_> {
        self.notify.notified()
    }
}

struct SideQuestionSession {
    provider: Arc<AcpProviderRuntime>,
    driver_scope_key: String,
    driver_gen: u64,
    driver: Arc<dyn AgentDriver>,
    mode: SideQuestionContextMode,
    active_turn: Option<Arc<SideQuestionTurnCancel>>,
}

#[derive(Default)]
struct SideQuestionStore {
    sessions: HashMap<String, SideQuestionSession>,
    sessions_by_qid: HashMap<String, String>,
    in_flight_qids: HashSet<String>,
    cancelled_qids: HashSet<String>,
}

struct InFlightQidGuard {
    store: Arc<Mutex<SideQuestionStore>>,
    qid: String,
}

impl Drop for InFlightQidGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.store.lock() {
            guard.in_flight_qids.remove(&self.qid);
            guard.cancelled_qids.remove(&self.qid);
        }
    }
}

pub(super) struct SideQuestionService {
    runtime: Arc<EngineRuntime>,
    store: Arc<Mutex<SideQuestionStore>>,
    next_qid_seq: AtomicU64,
}

impl SideQuestionService {
    pub(super) fn new(runtime: Arc<EngineRuntime>) -> Self {
        Self {
            runtime,
            store: Arc::new(Mutex::new(SideQuestionStore::default())),
            next_qid_seq: AtomicU64::new(1),
        }
    }

    fn clear_cancelled_qid(&self, qid: &str) {
        if let Ok(mut guard) = self.store.lock() {
            guard.cancelled_qids.remove(qid);
        }
    }

    #[cfg(test)]
    pub(super) fn cancelled_qids_len(&self) -> usize {
        self.store
            .lock()
            .map(|g| g.cancelled_qids.len())
            .unwrap_or(0)
    }

    async fn invalidate_on_rpc_error(
        &self,
        provider: &AcpProviderRuntime,
        driver_scope_key: &str,
        driver: &Arc<dyn AgentDriver>,
        driver_gen: u64,
        timed_out: bool,
    ) {
        let invalidated = if timed_out {
            provider
                .force_invalidate_driver(driver_scope_key, driver, driver_gen, &self.runtime.state)
                .await
        } else {
            provider
                .invalidate_driver_if_dead(
                    driver_scope_key,
                    driver,
                    driver_gen,
                    &self.runtime.state,
                )
                .await
        };
        for tid in invalidated {
            self.runtime.reconcile_parent_idle(&tid, true);
        }
    }

    async fn cancel_and_close_driver_session(driver: &dyn AgentDriver, session_id: &str) {
        if driver.is_running() {
            let _ = tokio::time::timeout(CLOSE_SESSION_TIMEOUT, driver.cancel_session(session_id))
                .await;
            let _ =
                tokio::time::timeout(CLOSE_SESSION_TIMEOUT, driver.close_session(session_id)).await;
        }
    }

    pub(super) async fn submit_side_question(
        &self,
        thread_id: Option<&str>,
        question_id: Option<&str>,
        prompt: &str,
        mode: SideQuestionContextMode,
        acp_session_id: Option<&str>,
    ) -> Result<SideQuestionDispatchResult, EngineError> {
        let trimmed_prompt = prompt.trim();
        if trimmed_prompt.is_empty() {
            return Err(EngineError::InvalidParams(
                "side question prompt must not be empty".to_string(),
            ));
        }

        let resolved_qid = question_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("sq-{}", self.next_qid_seq.fetch_add(1, Ordering::Relaxed)));

        if let Some(existing_sid) = acp_session_id.map(str::trim).filter(|s| !s.is_empty()) {
            return self
                .dispatch_followup(existing_sid, &resolved_qid, trimmed_prompt)
                .await;
        }

        {
            let mut guard = self
                .store
                .lock()
                .map_err(|_| EngineError::Storage("side question state poisoned".to_string()))?;
            guard.in_flight_qids.insert(resolved_qid.clone());
        }
        let _in_flight_guard = InFlightQidGuard {
            store: Arc::clone(&self.store),
            qid: resolved_qid.clone(),
        };

        let setup_res = async {
            let thread_opt = self.resolve_optional_thread(thread_id, mode)?;
            let (provider, cfg) = self.resolve_provider_and_config(thread_opt.as_ref())?;
            let (driver_scope_key, spawn_config, session_cwd) = self
                .prepare_spawn_and_cwd(thread_opt.as_ref(), &cfg)
                .await?;
            let (driver, driver_gen, caps) = provider
                .ensure_driver_with_caps(
                    &driver_scope_key,
                    &spawn_config,
                    self.runtime.driver_registry.next_generation_seq(),
                )
                .await?;
            let session_id = match mode {
                SideQuestionContextMode::Btw => {
                    self.open_btw_session(
                        &provider,
                        &driver,
                        &driver_scope_key,
                        driver_gen,
                        caps.session_capabilities.fork,
                        thread_opt.as_ref(),
                        &session_cwd,
                    )
                    .await?
                }
                SideQuestionContextMode::Ask => {
                    match tokio::time::timeout(
                        super::providers::ACP_SESSION_RPC_TIMEOUT,
                        driver.new_session_with_mcp(&session_cwd, None, &[]),
                    )
                    .await
                    {
                        Ok(Ok(info)) => info.session_id,
                        Ok(Err(err)) => {
                            let msg = format_driver_failure(
                                "ACP new_session failed",
                                &err,
                                driver.as_ref(),
                            );
                            self.invalidate_on_rpc_error(
                                &provider,
                                &driver_scope_key,
                                &driver,
                                driver_gen,
                                false,
                            )
                            .await;
                            return Err(EngineError::Transport(msg));
                        }
                        Err(_elapsed) => {
                            self.invalidate_on_rpc_error(
                                &provider,
                                &driver_scope_key,
                                &driver,
                                driver_gen,
                                true,
                            )
                            .await;
                            return Err(EngineError::Transport(format!(
                                "ACP new_session timed out after {}ms",
                                super::providers::ACP_SESSION_RPC_TIMEOUT.as_millis()
                            )));
                        }
                    }
                }
            };
            Ok((provider, driver_scope_key, driver_gen, driver, session_id))
        }
        .await;

        let (provider, driver_scope_key, driver_gen, driver, session_id) = match setup_res {
            Ok(tuple) => tuple,
            Err(err) => {
                self.clear_cancelled_qid(&resolved_qid);
                return Err(err);
            }
        };

        let turn_cancel = Arc::new(SideQuestionTurnCancel::new());
        let pre_cancelled = {
            let mut guard = self
                .store
                .lock()
                .map_err(|_| EngineError::Storage("side question state poisoned".to_string()))?;
            if guard.cancelled_qids.remove(&resolved_qid) {
                true
            } else {
                guard.sessions.insert(
                    session_id.clone(),
                    SideQuestionSession {
                        provider: Arc::clone(&provider),
                        driver_scope_key: driver_scope_key.clone(),
                        driver_gen,
                        driver: Arc::clone(&driver),
                        mode,
                        active_turn: Some(Arc::clone(&turn_cancel)),
                    },
                );
                guard
                    .sessions_by_qid
                    .insert(resolved_qid.clone(), session_id.clone());
                false
            }
        };
        if pre_cancelled {
            let _ = tokio::time::timeout(CLOSE_SESSION_TIMEOUT, driver.close_session(&session_id))
                .await;
            return Ok(SideQuestionDispatchResult {
                question_id: resolved_qid,
                acp_session_id: session_id,
            });
        }

        let rx = match tokio::time::timeout(
            super::providers::ACP_SESSION_RPC_TIMEOUT,
            driver.send_prompt(&session_id, trimmed_prompt),
        )
        .await
        {
            Ok(Ok(rx)) => rx,
            Ok(Err(err)) => {
                if let Ok(mut guard) = self.store.lock() {
                    guard.sessions.remove(&session_id);
                    guard.sessions_by_qid.remove(&resolved_qid);
                    guard.cancelled_qids.remove(&resolved_qid);
                }
                self.invalidate_on_rpc_error(
                    &provider,
                    &driver_scope_key,
                    &driver,
                    driver_gen,
                    false,
                )
                .await;
                Self::cancel_and_close_driver_session(driver.as_ref(), &session_id).await;
                return Err(driver_err_to_engine(err));
            }
            Err(_elapsed) => {
                if let Ok(mut guard) = self.store.lock() {
                    guard.sessions.remove(&session_id);
                    guard.sessions_by_qid.remove(&resolved_qid);
                    guard.cancelled_qids.remove(&resolved_qid);
                }
                self.invalidate_on_rpc_error(
                    &provider,
                    &driver_scope_key,
                    &driver,
                    driver_gen,
                    true,
                )
                .await;
                return Err(EngineError::Transport(format!(
                    "ACP send_prompt timed out after {}ms",
                    super::providers::ACP_SESSION_RPC_TIMEOUT.as_millis()
                )));
            }
        };

        let cancelled_in_flight = {
            let mut guard = self
                .store
                .lock()
                .map_err(|_| EngineError::Storage("side question state poisoned".to_string()))?;
            let cancelled = turn_cancel.is_cancelled()
                || guard.cancelled_qids.remove(&resolved_qid)
                || !guard.sessions.contains_key(&session_id);
            if cancelled {
                guard.sessions.remove(&session_id);
                guard.sessions_by_qid.retain(|_, sid| sid != &session_id);
            }
            cancelled
        };
        if cancelled_in_flight {
            Self::cancel_and_close_driver_session(driver.as_ref(), &session_id).await;
            return Ok(SideQuestionDispatchResult {
                question_id: resolved_qid,
                acp_session_id: session_id,
            });
        }

        Self::spawn_stream_forwarder(
            Arc::clone(&self.runtime),
            Arc::clone(&self.store),
            driver,
            resolved_qid.clone(),
            session_id.clone(),
            mode,
            turn_cancel,
            rx,
        );

        Ok(SideQuestionDispatchResult {
            question_id: resolved_qid,
            acp_session_id: session_id,
        })
    }

    pub(super) async fn close_side_question(
        &self,
        _thread_id: Option<&str>,
        acp_session_id: &str,
    ) -> Result<(), EngineError> {
        let sid = acp_session_id.trim();
        if sid.is_empty() {
            return Err(EngineError::InvalidParams(
                "acp_session_id must not be empty".to_string(),
            ));
        }
        let (resolved_sid, removed) = {
            let mut guard = self
                .store
                .lock()
                .map_err(|_| EngineError::Storage("side question state poisoned".to_string()))?;
            let resolved_sid = guard
                .sessions_by_qid
                .remove(sid)
                .unwrap_or_else(|| sid.to_string());
            let removed = guard.sessions.remove(&resolved_sid);
            if removed.is_some() {
                guard.sessions_by_qid.retain(|_, v| v != &resolved_sid);
            } else if guard.in_flight_qids.contains(sid) {
                guard.cancelled_qids.insert(sid.to_string());
            }
            (resolved_sid, removed)
        };
        if let Some(session) = removed {
            if let Some(turn) = session.active_turn.as_ref() {
                turn.cancel();
            }
            Self::cancel_and_close_driver_session(session.driver.as_ref(), &resolved_sid).await;
        }
        Ok(())
    }

    async fn dispatch_followup(
        &self,
        existing_sid: &str,
        question_id: &str,
        prompt: &str,
    ) -> Result<SideQuestionDispatchResult, EngineError> {
        let turn_cancel = Arc::new(SideQuestionTurnCancel::new());
        enum FollowupPrep {
            CancelledSession(Arc<dyn AgentDriver>),
            Ready {
                provider: Arc<AcpProviderRuntime>,
                driver_scope_key: String,
                driver_gen: u64,
                driver: Arc<dyn AgentDriver>,
                mode: SideQuestionContextMode,
            },
        }
        let prep = {
            let mut guard = self
                .store
                .lock()
                .map_err(|_| EngineError::Storage("side question state poisoned".to_string()))?;
            let q_cancelled = guard.cancelled_qids.remove(question_id);
            let s_cancelled = guard.cancelled_qids.remove(existing_sid);
            if q_cancelled || s_cancelled {
                let removed = guard.sessions.remove(existing_sid);
                guard.sessions_by_qid.retain(|_, sid| sid != existing_sid);
                match removed {
                    Some(session) => {
                        if let Some(turn) = session.active_turn.as_ref() {
                            turn.cancel();
                        }
                        FollowupPrep::CancelledSession(session.driver)
                    }
                    None => {
                        return Err(EngineError::NotFound(format!(
                            "side-question session {existing_sid}"
                        )));
                    }
                }
            } else {
                let (provider, driver_scope_key, driver_gen, driver, mode) = {
                    let session = guard.sessions.get_mut(existing_sid).ok_or_else(|| {
                        EngineError::NotFound(format!("side-question session {existing_sid}"))
                    })?;
                    if session.active_turn.is_some() {
                        return Err(EngineError::InvalidParams(
                            "a side-question turn is already in progress for this session"
                                .to_string(),
                        ));
                    }
                    if !session.driver.is_running() {
                        return Err(EngineError::Transport(
                            "side-question agent driver is not running".to_string(),
                        ));
                    }
                    session.active_turn = Some(Arc::clone(&turn_cancel));
                    (
                        Arc::clone(&session.provider),
                        session.driver_scope_key.clone(),
                        session.driver_gen,
                        Arc::clone(&session.driver),
                        session.mode,
                    )
                };
                guard
                    .sessions_by_qid
                    .insert(question_id.to_string(), existing_sid.to_string());
                FollowupPrep::Ready {
                    provider,
                    driver_scope_key,
                    driver_gen,
                    driver,
                    mode,
                }
            }
        };

        let (provider, driver_scope_key, driver_gen, driver, mode) = match prep {
            FollowupPrep::CancelledSession(driver) => {
                Self::cancel_and_close_driver_session(driver.as_ref(), existing_sid).await;
                return Ok(SideQuestionDispatchResult {
                    question_id: question_id.to_string(),
                    acp_session_id: existing_sid.to_string(),
                });
            }
            FollowupPrep::Ready {
                provider,
                driver_scope_key,
                driver_gen,
                driver,
                mode,
            } => (provider, driver_scope_key, driver_gen, driver, mode),
        };

        let rx = match tokio::time::timeout(
            super::providers::ACP_SESSION_RPC_TIMEOUT,
            driver.send_prompt(existing_sid, prompt),
        )
        .await
        {
            Ok(Ok(rx)) => rx,
            Ok(Err(err)) => {
                if let Ok(mut guard) = self.store.lock() {
                    if let Some(session) = guard.sessions.get_mut(existing_sid) {
                        if session
                            .active_turn
                            .as_ref()
                            .is_some_and(|t| Arc::ptr_eq(t, &turn_cancel))
                        {
                            session.active_turn = None;
                        }
                    }
                    guard.sessions_by_qid.remove(question_id);
                    guard.cancelled_qids.remove(question_id);
                }
                self.invalidate_on_rpc_error(
                    &provider,
                    &driver_scope_key,
                    &driver,
                    driver_gen,
                    false,
                )
                .await;
                return Err(driver_err_to_engine(err));
            }
            Err(_elapsed) => {
                if let Ok(mut guard) = self.store.lock() {
                    guard.sessions.remove(existing_sid);
                    guard.sessions_by_qid.retain(|_, sid| sid != existing_sid);
                    guard.cancelled_qids.remove(question_id);
                }
                self.invalidate_on_rpc_error(
                    &provider,
                    &driver_scope_key,
                    &driver,
                    driver_gen,
                    true,
                )
                .await;
                return Err(EngineError::Transport(format!(
                    "ACP send_prompt timed out after {}ms",
                    super::providers::ACP_SESSION_RPC_TIMEOUT.as_millis()
                )));
            }
        };

        let cancelled_in_flight = {
            let mut guard = self
                .store
                .lock()
                .map_err(|_| EngineError::Storage("side question state poisoned".to_string()))?;
            let cancelled = turn_cancel.is_cancelled()
                || guard.cancelled_qids.remove(question_id)
                || guard.cancelled_qids.remove(existing_sid)
                || !guard.sessions.contains_key(existing_sid);
            if cancelled {
                guard.sessions.remove(existing_sid);
                guard.sessions_by_qid.retain(|_, sid| sid != existing_sid);
            }
            cancelled
        };
        if cancelled_in_flight {
            Self::cancel_and_close_driver_session(driver.as_ref(), existing_sid).await;
            return Ok(SideQuestionDispatchResult {
                question_id: question_id.to_string(),
                acp_session_id: existing_sid.to_string(),
            });
        }

        Self::spawn_stream_forwarder(
            Arc::clone(&self.runtime),
            Arc::clone(&self.store),
            driver,
            question_id.to_string(),
            existing_sid.to_string(),
            mode,
            turn_cancel,
            rx,
        );

        Ok(SideQuestionDispatchResult {
            question_id: question_id.to_string(),
            acp_session_id: existing_sid.to_string(),
        })
    }

    fn resolve_optional_thread(
        &self,
        thread_id: Option<&str>,
        mode: SideQuestionContextMode,
    ) -> Result<Option<Thread>, EngineError> {
        let Some(raw) = thread_id.map(str::trim).filter(|s| !s.is_empty()) else {
            return Ok(None);
        };
        let tid: ThreadId =
            parse_typed_id(raw).ok_or_else(|| EngineError::NotFound(format!("thread {raw}")))?;
        let thread = self
            .runtime
            .storage
            .get_thread(&tid)
            .map_err(storage_err)?
            .ok_or_else(|| EngineError::NotFound(format!("thread {raw}")))?;
        if mode == SideQuestionContextMode::Btw && thread.kind != ThreadKind::Agent {
            return Err(EngineError::InvalidParams(format!(
                "cannot run /btw on a {} thread",
                thread.kind
            )));
        }
        Ok(Some(thread))
    }

    fn resolve_provider_and_config(
        &self,
        thread: Option<&Thread>,
    ) -> Result<(Arc<AcpProviderRuntime>, AcpBackendConfig), EngineError> {
        let provider_opt = match thread {
            Some(t) => self
                .runtime
                .driver_registry
                .resolve_runtime_for_thread(t, self.runtime.prefs.as_ref())?,
            None => self
                .runtime
                .driver_registry
                .effective_available_default_provider(self.runtime.prefs.as_ref()),
        };
        provider_opt
            .and_then(|p| p.acp_config(&self.runtime.cwd).map(|cfg| (p, cfg)))
            .ok_or_else(|| EngineError::Transport("no ACP agent configured".to_string()))
    }

    async fn prepare_spawn_and_cwd(
        &self,
        thread: Option<&Thread>,
        cfg: &AcpBackendConfig,
    ) -> Result<(String, AcpSpawnConfig, PathBuf), EngineError> {
        if let Some(t) = thread {
            let (scope_key, prepared) = self
                .runtime
                .prepare_profile_spawn_for_thread(t, cfg)
                .await?;
            let session_cwd = prepared.session_cwd.unwrap_or_else(|| {
                let resolved = self.runtime.resolve_thread_cwd(t);
                if resolved.is_dir() {
                    resolved
                } else {
                    cfg.cwd.clone()
                }
            });
            return Ok((scope_key, prepared.spawn_config, session_cwd));
        }

        let mut base_spawn = AcpSpawnConfig::new(&cfg.command, cfg.args.clone())
            .with_cwd(&cfg.cwd)
            .without_env("CLAUDECODE")
            .without_env("CLAUDE_CODE_ENTRYPOINT");
        if let Some(method) = cfg.auth_method.as_deref().filter(|m| !m.is_empty()) {
            base_spawn = base_spawn.with_auth_method(method);
        }
        Ok((
            "side-question-default".to_string(),
            base_spawn,
            cfg.cwd.clone(),
        ))
    }

    #[allow(clippy::too_many_arguments)]
    async fn open_btw_session(
        &self,
        provider: &Arc<AcpProviderRuntime>,
        driver: &Arc<dyn AgentDriver>,
        driver_scope_key: &str,
        driver_gen: u64,
        supports_fork: bool,
        thread_opt: Option<&Thread>,
        session_cwd: &Path,
    ) -> Result<String, EngineError> {
        if supports_fork {
            if let Some(thread) = thread_opt {
                let tid_str = thread.id.0.to_string();
                let active_parent_sid = {
                    let state = self.runtime.lock()?;
                    state
                        .active_acp_sessions
                        .get(&tid_str)
                        .filter(|s| {
                            s.provider_id == provider.id
                                && s.driver_scope_key == driver_scope_key
                                && !s.cmd_tx.is_closed()
                        })
                        .map(|s| s.session_id.clone())
                };
                if let Some(parent_sid) = active_parent_sid {
                    match tokio::time::timeout(
                        super::providers::ACP_SESSION_RPC_TIMEOUT,
                        driver.fork_session(&parent_sid, session_cwd, &[]),
                    )
                    .await
                    {
                        Ok(Ok(info)) => return Ok(info.session_id),
                        Ok(Err(err)) => {
                            if !driver.is_running() {
                                let msg = format_driver_failure(
                                    "ACP fork_session failed",
                                    &err,
                                    driver.as_ref(),
                                );
                                self.invalidate_on_rpc_error(
                                    provider,
                                    driver_scope_key,
                                    driver,
                                    driver_gen,
                                    false,
                                )
                                .await;
                                return Err(EngineError::Transport(msg));
                            }
                            tracing::debug!(
                                thread_id = %tid_str,
                                session_id = %parent_sid,
                                error = %err,
                                "ACP fork_session failed on live driver; falling back to ContextCompiler new_session"
                            );
                        }
                        Err(_elapsed) => {
                            self.invalidate_on_rpc_error(
                                provider,
                                driver_scope_key,
                                driver,
                                driver_gen,
                                true,
                            )
                            .await;
                            return Err(EngineError::Transport(format!(
                                "ACP fork_session timed out after {}ms",
                                super::providers::ACP_SESSION_RPC_TIMEOUT.as_millis()
                            )));
                        }
                    }
                }
            }
        }

        let append = match thread_opt {
            Some(thread) => {
                let mut payload = ContextCompiler::new("")
                    .compile_thread_context(self.runtime.storage.as_ref(), thread.id)
                    .map_err(storage_err)?;
                payload.trunk_path.retain(|n| !is_internal_root_node(n));
                let include_branch = !payload.branch_turns.is_empty();
                payload.build_acp_system_prompt_append(include_branch, ACP_SYSTEM_PROMPT_MAX_CHARS)
            }
            None => String::new(),
        };
        let append_opt = (!append.trim().is_empty()).then_some(append.as_str());
        match tokio::time::timeout(
            super::providers::ACP_SESSION_RPC_TIMEOUT,
            driver.new_session_with_mcp(session_cwd, append_opt, &[]),
        )
        .await
        {
            Ok(Ok(info)) => Ok(info.session_id),
            Ok(Err(err)) => {
                let msg = format_driver_failure("ACP new_session failed", &err, driver.as_ref());
                self.invalidate_on_rpc_error(provider, driver_scope_key, driver, driver_gen, false)
                    .await;
                Err(EngineError::Transport(msg))
            }
            Err(_elapsed) => {
                self.invalidate_on_rpc_error(provider, driver_scope_key, driver, driver_gen, true)
                    .await;
                Err(EngineError::Transport(format!(
                    "ACP new_session timed out after {}ms",
                    super::providers::ACP_SESSION_RPC_TIMEOUT.as_millis()
                )))
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_stream_forwarder(
        runtime: Arc<EngineRuntime>,
        store: Arc<Mutex<SideQuestionStore>>,
        driver: Arc<dyn AgentDriver>,
        question_id: String,
        acp_session_id: String,
        context_mode: SideQuestionContextMode,
        turn_cancel: Arc<SideQuestionTurnCancel>,
        mut rx: mpsc::UnboundedReceiver<DriverEvent>,
    ) {
        tokio::spawn(async move {
            let mut answer = String::new();
            let mut finished = false;
            let notified = turn_cancel.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if !turn_cancel.is_cancelled() {
                loop {
                    tokio::select! {
                        biased;
                        _ = &mut notified => break,
                        maybe_ev = rx.recv() => {
                            let Some(ev) = maybe_ev else {
                                break;
                            };
                            if turn_cancel.is_cancelled() {
                                break;
                            }
                            match ev {
                                DriverEvent::StreamChunk {
                                    text,
                                    parent_tool_use_id,
                                    ..
                                } => {
                                    if parent_tool_use_id
                                        .as_deref()
                                        .is_some_and(|s| !s.trim().is_empty())
                                    {
                                        continue;
                                    }
                                    answer.push_str(&text);
                                    runtime.emit_tui(EngineStreamEvent::SideQuestionChunk {
                                        question_id: question_id.clone(),
                                        text,
                                        thought: false,
                                    });
                                }
                                DriverEvent::ThoughtChunk {
                                    text,
                                    parent_tool_use_id,
                                    ..
                                } => {
                                    if parent_tool_use_id
                                        .as_deref()
                                        .is_some_and(|s| !s.trim().is_empty())
                                    {
                                        continue;
                                    }
                                    runtime.emit_tui(EngineStreamEvent::SideQuestionChunk {
                                        question_id: question_id.clone(),
                                        text,
                                        thought: true,
                                    });
                                }
                                DriverEvent::PermissionRequested { request_id, .. } => {
                                    let _ = tokio::time::timeout(
                                        super::listener_meta::PERMISSION_CANCEL_TIMEOUT,
                                        driver.respond_permission(request_id, None),
                                    )
                                    .await;
                                }
                                DriverEvent::PromptCompleted { .. } => {
                                    finished = true;
                                    runtime.emit_tui(EngineStreamEvent::SideQuestionCompleted {
                                        question_id: question_id.clone(),
                                        acp_session_id: acp_session_id.clone(),
                                        answer: std::mem::take(&mut answer),
                                        context_mode,
                                    });
                                    break;
                                }
                                DriverEvent::Error { message, .. } => {
                                    finished = true;
                                    if !turn_cancel.is_cancelled() {
                                        runtime.emit_tui(EngineStreamEvent::SideQuestionError {
                                            question_id: question_id.clone(),
                                            message,
                                        });
                                    }
                                    break;
                                }
                                _ => {}
                            }
                        }
                    }
                }
            }
            if !finished && !turn_cancel.is_cancelled() {
                if !answer.is_empty() {
                    runtime.emit_tui(EngineStreamEvent::SideQuestionCompleted {
                        question_id,
                        acp_session_id: acp_session_id.clone(),
                        answer,
                        context_mode,
                    });
                } else {
                    runtime.emit_tui(EngineStreamEvent::SideQuestionError {
                        question_id,
                        message: "side-question stream closed unexpectedly".to_string(),
                    });
                }
            }
            if let Ok(mut guard) = store.lock() {
                if let Some(session) = guard.sessions.get_mut(&acp_session_id) {
                    if session
                        .active_turn
                        .as_ref()
                        .is_some_and(|t| Arc::ptr_eq(t, &turn_cancel))
                    {
                        session.active_turn = None;
                    }
                }
            }
        });
    }
}
