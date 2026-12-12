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
use tokio::sync::mpsc;

use super::super::types::{
    driver_err_to_engine, format_driver_failure, is_internal_root_node, parse_typed_id,
    storage_err, AcpBackendConfig, EngineError, ACP_SYSTEM_PROMPT_MAX_CHARS, CLOSE_SESSION_TIMEOUT,
};
use super::providers::AcpProviderRuntime;
use super::EngineRuntime;

struct SideQuestionSession {
    driver: Arc<dyn AgentDriver>,
    mode: SideQuestionContextMode,
    cancelled: Arc<AtomicBool>,
}

pub(super) struct SideQuestionService {
    runtime: Arc<EngineRuntime>,
    sessions: Mutex<HashMap<String, SideQuestionSession>>,
    sessions_by_qid: Mutex<HashMap<String, String>>,
    cancelled_qids: Mutex<HashSet<String>>,
    next_qid_seq: AtomicU64,
}

impl SideQuestionService {
    pub(super) fn new(runtime: Arc<EngineRuntime>) -> Self {
        Self {
            runtime,
            sessions: Mutex::new(HashMap::new()),
            sessions_by_qid: Mutex::new(HashMap::new()),
            cancelled_qids: Mutex::new(HashSet::new()),
            next_qid_seq: AtomicU64::new(1),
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

        let thread_opt = self.resolve_optional_thread(thread_id, mode)?;
        let (provider, cfg) = self.resolve_provider_and_config(thread_opt.as_ref())?;
        let (driver_scope_key, spawn_config, session_cwd) = self
            .prepare_spawn_and_cwd(thread_opt.as_ref(), &cfg)
            .await?;

        let (driver, _driver_gen, caps) = provider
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
                    caps.session_capabilities.fork,
                    thread_opt.as_ref(),
                    &session_cwd,
                )
                .await?
            }
            SideQuestionContextMode::Ask => {
                match driver.new_session_with_mcp(&session_cwd, None, &[]).await {
                    Ok(info) => info.session_id,
                    Err(err) => {
                        let msg =
                            format_driver_failure("ACP new_session failed", &err, driver.as_ref());
                        return Err(EngineError::Transport(msg));
                    }
                }
            }
        };

        let was_cancelled = self
            .cancelled_qids
            .lock()
            .map(|mut set| set.remove(&resolved_qid))
            .unwrap_or(false);
        if was_cancelled {
            let _ = tokio::time::timeout(CLOSE_SESSION_TIMEOUT, driver.close_session(&session_id))
                .await;
            return Ok(SideQuestionDispatchResult {
                question_id: resolved_qid,
                acp_session_id: session_id,
            });
        }

        let cancelled = Arc::new(AtomicBool::new(false));
        let rx = driver
            .send_prompt(&session_id, trimmed_prompt)
            .await
            .map_err(driver_err_to_engine)?;

        if let Ok(mut guard) = self.sessions.lock() {
            guard.insert(
                session_id.clone(),
                SideQuestionSession {
                    driver: Arc::clone(&driver),
                    mode,
                    cancelled: Arc::clone(&cancelled),
                },
            );
        }
        if let Ok(mut qmap) = self.sessions_by_qid.lock() {
            qmap.insert(resolved_qid.clone(), session_id.clone());
        }

        Self::spawn_stream_forwarder(
            Arc::clone(&self.runtime),
            driver,
            resolved_qid.clone(),
            session_id.clone(),
            mode,
            cancelled,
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
        let resolved_sid = self
            .sessions_by_qid
            .lock()
            .ok()
            .and_then(|mut map| map.remove(sid))
            .unwrap_or_else(|| sid.to_string());
        let removed = self
            .sessions
            .lock()
            .ok()
            .and_then(|mut guard| guard.remove(&resolved_sid));
        if let Some(session) = removed {
            if let Ok(mut map) = self.sessions_by_qid.lock() {
                map.retain(|_, v| v != &resolved_sid);
            }
            session.cancelled.store(true, Ordering::SeqCst);
            if session.driver.is_running() {
                let _ = tokio::time::timeout(
                    CLOSE_SESSION_TIMEOUT,
                    session.driver.cancel_session(&resolved_sid),
                )
                .await;
                let _ = tokio::time::timeout(
                    CLOSE_SESSION_TIMEOUT,
                    session.driver.close_session(&resolved_sid),
                )
                .await;
            }
        } else if let Ok(mut cancelled_set) = self.cancelled_qids.lock() {
            cancelled_set.insert(sid.to_string());
        }
        Ok(())
    }

    async fn dispatch_followup(
        &self,
        existing_sid: &str,
        question_id: &str,
        prompt: &str,
    ) -> Result<SideQuestionDispatchResult, EngineError> {
        let (driver, mode, cancelled) = {
            let guard = self
                .sessions
                .lock()
                .map_err(|_| EngineError::Storage("side question state poisoned".to_string()))?;
            let session = guard.get(existing_sid).ok_or_else(|| {
                EngineError::NotFound(format!("side-question session {existing_sid}"))
            })?;
            session.cancelled.store(false, Ordering::SeqCst);
            (
                Arc::clone(&session.driver),
                session.mode,
                Arc::clone(&session.cancelled),
            )
        };

        if !driver.is_running() {
            return Err(EngineError::Transport(
                "side-question agent driver is not running".to_string(),
            ));
        }

        let rx = driver
            .send_prompt(existing_sid, prompt)
            .await
            .map_err(driver_err_to_engine)?;

        Self::spawn_stream_forwarder(
            Arc::clone(&self.runtime),
            driver,
            question_id.to_string(),
            existing_sid.to_string(),
            mode,
            cancelled,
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

    async fn open_btw_session(
        &self,
        provider: &Arc<AcpProviderRuntime>,
        driver: &Arc<dyn AgentDriver>,
        driver_scope_key: &str,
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
                    match driver.fork_session(&parent_sid, session_cwd, &[]).await {
                        Ok(info) => return Ok(info.session_id),
                        Err(err) => {
                            if !driver.is_running() {
                                let msg = format_driver_failure(
                                    "ACP fork_session failed",
                                    &err,
                                    driver.as_ref(),
                                );
                                return Err(EngineError::Transport(msg));
                            }
                            tracing::debug!(
                                thread_id = %tid_str,
                                session_id = %parent_sid,
                                error = %err,
                                "ACP fork_session failed on live driver; falling back to ContextCompiler new_session"
                            );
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
        let info = driver
            .new_session_with_mcp(session_cwd, append_opt, &[])
            .await
            .map_err(|err| {
                EngineError::Transport(format_driver_failure(
                    "ACP new_session failed",
                    &err,
                    driver.as_ref(),
                ))
            })?;
        Ok(info.session_id)
    }

    fn spawn_stream_forwarder(
        runtime: Arc<EngineRuntime>,
        driver: Arc<dyn AgentDriver>,
        question_id: String,
        acp_session_id: String,
        context_mode: SideQuestionContextMode,
        cancelled: Arc<AtomicBool>,
        mut rx: mpsc::UnboundedReceiver<DriverEvent>,
    ) {
        tokio::spawn(async move {
            let mut answer = String::new();
            let mut finished = false;
            while let Some(ev) = rx.recv().await {
                if cancelled.load(Ordering::SeqCst) {
                    return;
                }
                match ev {
                    DriverEvent::StreamChunk { text, .. } => {
                        answer.push_str(&text);
                        runtime.emit_tui(EngineStreamEvent::SideQuestionChunk {
                            question_id: question_id.clone(),
                            text,
                            thought: false,
                        });
                    }
                    DriverEvent::ThoughtChunk { text, .. } => {
                        runtime.emit_tui(EngineStreamEvent::SideQuestionChunk {
                            question_id: question_id.clone(),
                            text,
                            thought: true,
                        });
                    }
                    DriverEvent::PermissionRequested { request_id, .. } => {
                        // Side questions are strictly read-only and never block on permissions.
                        let _ = driver.respond_permission(request_id, None).await;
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
                        if !cancelled.load(Ordering::SeqCst) {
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
            if !finished && !cancelled.load(Ordering::SeqCst) {
                if !answer.is_empty() {
                    runtime.emit_tui(EngineStreamEvent::SideQuestionCompleted {
                        question_id,
                        acp_session_id,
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
        });
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use async_trait::async_trait;
    use grein_acp::{
        AcpInitializeResult, AcpMcpServer, AcpPermissionOption, AcpSessionCapabilities,
        AcpSessionInfo, AcpSpawnConfig, AgentDriver, AgentDriverError, AgentDriverFactory,
        DriverEvent,
    };
    use grein_core::model::AuthorRole;
    use grein_core::port::dto::{EngineStreamEvent, SideQuestionContextMode};
    use grein_core::port::outbound::SessionRepository;
    use grein_core::storage::sqlite::SqliteStorage;
    use serde_json::json;
    use tokio::sync::mpsc;

    use super::super::super::ports::{AgentTurnPort, ThreadUseCasePort};
    use super::super::super::types::{parse_typed_id, AcpBackendConfig};
    use super::super::{ActiveAcpSession, EngineDependencies, InProcessEngine, SessionListenerCmd};

    #[derive(Default)]
    struct RecordedDriverCalls {
        new_sessions: Vec<(Option<String>, usize)>,
        fork_sessions: Vec<(String, usize)>,
        prompts: Vec<(String, String)>,
        permissions: Vec<(serde_json::Value, Option<String>)>,
        cancelled: Vec<String>,
        closed: Vec<String>,
    }

    struct FakeSideQuestionDriver {
        supports_fork: bool,
        calls: Arc<Mutex<RecordedDriverCalls>>,
        emit_permission: bool,
    }

    #[async_trait]
    impl AgentDriver for FakeSideQuestionDriver {
        fn is_running(&self) -> bool {
            true
        }

        async fn initialize(&self) -> Result<AcpInitializeResult, AgentDriverError> {
            Ok(AcpInitializeResult {
                protocol_version: 1,
                session_capabilities: AcpSessionCapabilities {
                    fork: self.supports_fork,
                    ..Default::default()
                },
                ..Default::default()
            })
        }

        async fn authenticate(&self, _method_id: &str) -> Result<(), AgentDriverError> {
            Ok(())
        }

        async fn new_session(
            &self,
            cwd: &Path,
            system_prompt_append: Option<&str>,
        ) -> Result<AcpSessionInfo, AgentDriverError> {
            self.new_session_with_mcp(cwd, system_prompt_append, &[]).await
        }

        async fn new_session_with_mcp(
            &self,
            _cwd: &Path,
            system_prompt_append: Option<&str>,
            mcp_servers: &[AcpMcpServer],
        ) -> Result<AcpSessionInfo, AgentDriverError> {
            let mut guard = self.calls.lock().unwrap();
            let idx = guard.new_sessions.len() + 1;
            guard
                .new_sessions
                .push((system_prompt_append.map(str::to_string), mcp_servers.len()));
            Ok(AcpSessionInfo {
                session_id: format!("sq-new-{idx}"),
                ..Default::default()
            })
        }

        async fn fork_session(
            &self,
            session_id: &str,
            _cwd: &Path,
            mcp_servers: &[AcpMcpServer],
        ) -> Result<AcpSessionInfo, AgentDriverError> {
            let mut guard = self.calls.lock().unwrap();
            let idx = guard.fork_sessions.len() + 1;
            guard
                .fork_sessions
                .push((session_id.to_string(), mcp_servers.len()));
            Ok(AcpSessionInfo {
                session_id: format!("sq-fork-{idx}"),
                ..Default::default()
            })
        }

        async fn send_prompt(
            &self,
            session_id: &str,
            prompt: &str,
        ) -> Result<mpsc::UnboundedReceiver<DriverEvent>, AgentDriverError> {
            self.calls
                .lock()
                .unwrap()
                .prompts
                .push((session_id.to_string(), prompt.to_string()));
            let (tx, rx) = mpsc::unbounded_channel();
            if self.emit_permission {
                let _ = tx.send(DriverEvent::PermissionRequested {
                    request_id: json!(77),
                    session_id: session_id.to_string(),
                    tool_call_id: "tc-1".into(),
                    tool_name: "bash".into(),
                    title: "Run bash".into(),
                    args: json!({}),
                    kind: None,
                    claude_tool_name: None,
                    options: vec![AcpPermissionOption {
                        option_id: "allow".into(),
                        name: "Allow".into(),
                        kind: "allow_once".into(),
                    }],
                });
            }
            let _ = tx.send(DriverEvent::ThoughtChunk {
                session_id: session_id.to_string(),
                text: "thinking".into(),
            });
            let _ = tx.send(DriverEvent::StreamChunk {
                session_id: session_id.to_string(),
                text: format!("ans:{prompt}"),
            });
            let _ = tx.send(DriverEvent::PromptCompleted {
                session_id: session_id.to_string(),
                stop_reason: "end_turn".into(),
                usage: None,
            });
            Ok(rx)
        }

        async fn respond_permission(
            &self,
            request_id: serde_json::Value,
            option_id: Option<&str>,
        ) -> Result<(), AgentDriverError> {
            self.calls
                .lock()
                .unwrap()
                .permissions
                .push((request_id, option_id.map(str::to_string)));
            Ok(())
        }

        async fn cancel_session(&self, session_id: &str) -> Result<(), AgentDriverError> {
            self.calls
                .lock()
                .unwrap()
                .cancelled
                .push(session_id.to_string());
            Ok(())
        }

        async fn close_session(&self, session_id: &str) -> Result<(), AgentDriverError> {
            self.calls
                .lock()
                .unwrap()
                .closed
                .push(session_id.to_string());
            Ok(())
        }

        async fn shutdown(&self) -> Result<(), AgentDriverError> {
            Ok(())
        }
    }

    struct FakeDriverFactory(Arc<FakeSideQuestionDriver>);

    #[async_trait]
    impl AgentDriverFactory for FakeDriverFactory {
        async fn spawn(
            &self,
            _config: &AcpSpawnConfig,
        ) -> Result<Arc<dyn AgentDriver>, AgentDriverError> {
            Ok(Arc::clone(&self.0) as Arc<dyn AgentDriver>)
        }
    }

    fn make_engine(
        supports_fork: bool,
        emit_permission: bool,
    ) -> (InProcessEngine, Arc<Mutex<RecordedDriverCalls>>) {
        let calls = Arc::new(Mutex::new(RecordedDriverCalls::default()));
        let driver = Arc::new(FakeSideQuestionDriver {
            supports_fork,
            calls: Arc::clone(&calls),
            emit_permission,
        });
        let storage = Arc::new(SqliteStorage::in_memory().expect("in_memory"));
        let cwd = std::env::temp_dir();
        let mut deps = EngineDependencies::for_storage(
            storage as Arc<dyn SessionRepository>,
            cwd.clone(),
            Some(AcpBackendConfig {
                command: "fake-acp".into(),
                args: vec![],
                auth_method: None,
                cwd,
            }),
        );
        deps.agent_factory = Arc::new(FakeDriverFactory(driver));
        (
            InProcessEngine::with_dependencies(deps).expect("engine"),
            calls,
        )
    }

    #[tokio::test]
    async fn btw_uses_fork_when_supported_is_nonblocking_and_autodenies_permissions() {
        let (engine, calls) = make_engine(true, true);
        let main = engine.ensure_main_thread().await.expect("main");
        let tid = parse_typed_id(&main.thread_id).expect("tid");
        let leaf = parse_typed_id(&main.active_leaf_id).expect("leaf");
        engine
            .runtime
            .persist_node_and_advance_leaf(tid, leaf, AuthorRole::User, "parent turn".into())
            .expect("seed user node");
        let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel::<SessionListenerCmd>();
        {
            let scope_key = {
                let thread = engine.runtime.storage.get_thread(&tid).unwrap().unwrap();
                engine.runtime.driver_scope_key_for_thread(&thread)
            };
            let mut state = engine.runtime.lock().unwrap();
            state.active_acp_sessions.insert(
                main.thread_id.clone(),
                ActiveAcpSession {
                    provider_id: "default".into(),
                    driver_scope_key: scope_key,
                    session_id: "parent-acp-1".into(),
                    driver_gen: 1,
                    supports_image_prompts: false,
                    model: None,
                    mode: None,
                    effort: None,
                    config_options: Vec::new(),
                    available_commands: Vec::new(),
                    has_legacy_model: false,
                    has_legacy_mode: false,
                    pending_landmarks: Vec::new(),
                    plan_entries: Vec::new(),
                    context_usage: None,
                    cmd_tx,
                    commands_notify: Arc::new(tokio::sync::Notify::new()),
                    listener_handle: None,
                },
            );
        }

        // Hold active thread turn lock: side question MUST NOT block on it!
        let _turn_lock = engine
            .runtime
            .acquire_thread_turn_lock(&main.thread_id)
            .await
            .expect("lock");
        let mut rx = engine.subscribe_tui_events();

        let dispatch = engine
            .submit_side_question(
                Some(&main.thread_id),
                Some("sq-btw-1"),
                "why is sky blue?",
                SideQuestionContextMode::Btw,
                None,
            )
            .await
            .expect("submit btw");
        assert_eq!(dispatch.question_id, "sq-btw-1");
        assert_eq!(dispatch.acp_session_id, "sq-fork-1");

        let mut completed = None;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while tokio::time::Instant::now() < deadline {
            if let Ok(Some(ev)) =
                tokio::time::timeout(Duration::from_millis(200), rx.recv()).await
            {
                assert!(
                    !matches!(ev, EngineStreamEvent::PermissionRequested { .. }),
                    "side question must never surface PermissionRequested to TUI"
                );
                if let EngineStreamEvent::SideQuestionCompleted { .. } = ev {
                    completed = Some(ev);
                    break;
                }
            }
        }
        assert_eq!(
            completed,
            Some(EngineStreamEvent::SideQuestionCompleted {
                question_id: "sq-btw-1".into(),
                acp_session_id: "sq-fork-1".into(),
                answer: "ans:why is sky blue?".into(),
                context_mode: SideQuestionContextMode::Btw,
            })
        );

        // Follow-up reuses the same ephemeral session_id
        let followup = engine
            .submit_side_question(
                Some(&main.thread_id),
                Some("sq-btw-2"),
                "follow up",
                SideQuestionContextMode::Btw,
                Some("sq-fork-1"),
            )
            .await
            .expect("followup");
        assert_eq!(followup.acp_session_id, "sq-fork-1");

        engine
            .close_side_question(Some(&main.thread_id), "sq-fork-1")
            .await
            .expect("close");

        {
            let recorded = calls.lock().unwrap();
            assert_eq!(recorded.fork_sessions, vec![("parent-acp-1".into(), 0)]);
            assert!(recorded.new_sessions.is_empty());
            assert_eq!(recorded.permissions, vec![(json!(77), None)]);
            assert_eq!(recorded.cancelled, vec!["sq-fork-1".to_string()]);
            assert_eq!(recorded.closed, vec!["sq-fork-1".to_string()]);
        }

        // Verify SQLite transcript was NOT modified by side questions
        let transcript = engine
            .get_thread_transcript(&main.thread_id)
            .await
            .expect("transcript");
        assert_eq!(transcript.len(), 1);
        assert_eq!(transcript[0].content, "parent turn");
    }

    #[tokio::test]
    async fn btw_falls_back_to_context_compiler_and_ask_is_context_free() {
        let (engine, calls) = make_engine(false, false);
        let main = engine.ensure_main_thread().await.expect("main");
        let tid = parse_typed_id(&main.thread_id).expect("tid");
        let leaf = parse_typed_id(&main.active_leaf_id).expect("leaf");
        engine
            .runtime
            .persist_node_and_advance_leaf(
                tid,
                leaf,
                AuthorRole::User,
                "secret parent context".into(),
            )
            .expect("seed");

        let btw = engine
            .submit_side_question(
                Some(&main.thread_id),
                None,
                "btw question",
                SideQuestionContextMode::Btw,
                None,
            )
            .await
            .expect("btw");
        assert_eq!(btw.acp_session_id, "sq-new-1");

        let ask = engine
            .submit_side_question(
                Some(&main.thread_id),
                None,
                "ask question",
                SideQuestionContextMode::Ask,
                None,
            )
            .await
            .expect("ask");
        assert_eq!(ask.acp_session_id, "sq-new-2");

        let recorded = calls.lock().unwrap();
        assert!(recorded.fork_sessions.is_empty());
        assert_eq!(recorded.new_sessions.len(), 2);
        let btw_append = recorded.new_sessions[0]
            .0
            .as_deref()
            .expect("btw fallback must pass compiled context");
        assert!(btw_append.contains("secret parent context"));
        assert_eq!(recorded.new_sessions[0].1, 0);
        assert_eq!(recorded.new_sessions[1], (None, 0));
    }

    #[tokio::test]
    async fn agent_options_waits_for_concurrent_session_commands_when_turn_lock_busy() {
        let (engine, _calls) = make_engine(false, false);
        let main = engine.ensure_main_thread().await.expect("main");
        let turn_lock = engine
            .runtime
            .acquire_thread_turn_lock(&main.thread_id)
            .await
            .expect("lock");
        let runtime = Arc::clone(&engine.runtime);
        let tid_str = main.thread_id.clone();

        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(35)).await;
            let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel::<SessionListenerCmd>();
            let notify = Arc::new(tokio::sync::Notify::new());
            {
                let mut state = runtime.lock().unwrap();
                state.active_acp_sessions.insert(
                    tid_str.clone(),
                    ActiveAcpSession {
                        provider_id: "default".into(),
                        driver_scope_key: "scope".into(),
                        session_id: "s-busy".into(),
                        driver_gen: 1,
                        supports_image_prompts: false,
                        model: None,
                        mode: None,
                        effort: None,
                        config_options: Vec::new(),
                        available_commands: vec![grein_core::port::dto::AgentSlashCommand {
                            name: "compact".into(),
                            description: "Compact".into(),
                            arg_hint: Some("[focus]".into()),
                        }],
                        has_legacy_model: false,
                        has_legacy_mode: false,
                        pending_landmarks: Vec::new(),
                        plan_entries: Vec::new(),
                        context_usage: None,
                        cmd_tx,
                        commands_notify: Arc::clone(&notify),
                        listener_handle: None,
                    },
                );
            }
            notify.notify_waiters();
            drop(turn_lock);
        });

        let opts = engine
            .agent_options(&main.thread_id)
            .await
            .expect("agent_options");
        assert_eq!(opts.available_commands.len(), 1);
        assert_eq!(opts.available_commands[0].name, "compact");
        assert_eq!(opts.available_commands[0].arg_hint.as_deref(), Some("[focus]"));
    }
}

