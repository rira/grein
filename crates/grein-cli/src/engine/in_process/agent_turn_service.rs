use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use grein_acp::{
    AcpImageAttachment, PermissionDecision, SessionId as AcpSessionId, ThreadId as AcpThreadId,
};
use grein_core::model::{AuthorRole, ConversationNode, NodeId, ThreadId, ThreadKind, ThreadStatus};
use grein_core::port::dto::{
    EngineStreamEvent, ImageAttachment, PermissionDecisionScope, PlanEntryStatus,
};
use tokio::sync::{oneshot, watch};

use super::super::types::{
    decode_base64, image_extension_for_mime, parse_typed_id, select_permission_option_for_payload,
    storage_err, strip_base64_data_prefix, EngineError, EngineEvent, PermissionDecisionPayload,
    TurnDispatchResult,
};
use super::profile_service::ProfileService;
use super::registries::InFlightTurnGuard;
use super::{ActiveSessionHandle, EngineRuntime, SessionListenerCmd, StartupCancelGuard};

enum SubmitOutcome {
    SubmitFinished(Result<(), String>),
    TurnFinished(Result<NodeId, EngineError>),
    StreamClosed,
    ForceAborted,
}

async fn wait_force_abort(rx: &mut watch::Receiver<bool>) {
    let _ = rx.wait_for(|v| *v).await;
}

fn is_llm_inline_image_mime(mime_type: &str) -> bool {
    let base = mime_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    matches!(
        base.as_str(),
        "image/png" | "image/jpeg" | "image/gif" | "image/webp"
    )
}

fn policy_decision_to_record(decision: &PermissionDecisionPayload) -> Option<PermissionDecision> {
    match (decision.allow, decision.scope) {
        (true, Some(PermissionDecisionScope::Thread)) => Some(PermissionDecision::AlwaysThread),
        (true, Some(PermissionDecisionScope::Always | PermissionDecisionScope::Session)) => {
            Some(PermissionDecision::AlwaysSession)
        }
        (false, Some(PermissionDecisionScope::Thread)) => Some(PermissionDecision::DenyThread),
        (
            false,
            Some(
                PermissionDecisionScope::Always
                | PermissionDecisionScope::Session
                | PermissionDecisionScope::Deny,
            ),
        ) => Some(PermissionDecision::DenySession),
        _ => None,
    }
}

fn save_attachments_to_state_dir(
    state_dir: &Path,
    attachments: &[ImageAttachment],
) -> Result<Vec<std::path::PathBuf>, EngineError> {
    use std::io::Write;
    let dir = state_dir.join("attachments");
    grein_core::paths::ensure_private_dir(&dir).map_err(|e| {
        EngineError::Storage(format!("failed to create attachments dir {}: {e}", dir.display()))
    })?;
    let mut paths = Vec::with_capacity(attachments.len());
    for att in attachments {
        let bytes = decode_base64(&att.data_base64)?;
        let file_path = dir.join(format!("{}.{}", NodeId::new().0, image_extension_for_mime(&att.mime_type)));
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        }
        let mut file = opts.open(&file_path).map_err(|e| {
            EngineError::Storage(format!("failed to create attachment {}: {e}", file_path.display()))
        })?;
        file.write_all(&bytes).map_err(|e| {
            EngineError::Storage(format!("failed to write attachment {}: {e}", file_path.display()))
        })?;
        paths.push(file_path);
    }
    Ok(paths)
}

#[derive(Clone)]
pub(super) struct AgentTurnService {
    pub(super) runtime: Arc<EngineRuntime>,
    pub(super) profile_service: ProfileService,
}

impl AgentTurnService {
    pub(super) fn new(runtime: Arc<EngineRuntime>, profile_service: ProfileService) -> Self {
        Self {
            runtime,
            profile_service,
        }
    }

    pub(super) async fn send_turn(&self, prompt: &str) -> Result<TurnDispatchResult, EngineError> {
        if !self.runtime.driver_registry.has_any_available_provider() {
            let threads = self.runtime.storage.list_threads().map_err(storage_err)?;
            let target_agent = threads.iter().find(|t| t.kind == ThreadKind::Agent);
            if let Some(first_thread) = threads
                .iter()
                .find(|t| t.kind != ThreadKind::Group)
                .or_else(|| threads.first())
                .filter(|_| target_agent.is_none())
            {
                return Err(EngineError::InvalidParams(format!(
                    "cannot send agent prompt to a {} thread",
                    first_thread.kind
                )));
            }
            let parent = match target_agent {
                Some(agent_thread) => Some(agent_thread.active_leaf_id),
                None => self.runtime.lock()?.last_node,
            };
            let node_id = NodeId::new();
            let node = ConversationNode::new(node_id, parent, AuthorRole::User, prompt.to_string());
            self.runtime
                .storage
                .insert_node(&node)
                .map_err(storage_err)?;
            if let Some(agent_thread) = target_agent {
                self.runtime
                    .storage
                    .update_thread_leaf(&agent_thread.id, &node_id)
                    .map_err(storage_err)?;
            }
            self.runtime.lock()?.last_node = Some(node_id);
            if let Some(agent_thread) = target_agent {
                self.runtime.emit_tui(EngineStreamEvent::UserTurnStarted {
                    thread_id: agent_thread.id.0.to_string(),
                    queue_id: None,
                    user_node_id: node_id.0.to_string(),
                    content: prompt.to_string(),
                    attachment_count: 0,
                });
            }
            return Ok(TurnDispatchResult {
                node_id: node_id.0.to_string(),
            });
        }

        let main = self.profile_service.ensure_main_thread_profile().await?;
        self.send_turn_for_thread(&main.thread_id, prompt).await
    }

    pub(super) async fn send_turn_for_thread(
        &self,
        thread_id: &str,
        prompt: &str,
    ) -> Result<TurnDispatchResult, EngineError> {
        self.send_turn_inner(thread_id, prompt, &[]).await
    }

    pub(super) async fn send_turn_with_attachments(
        &self,
        thread_id: &str,
        prompt: &str,
        attachments: &[ImageAttachment],
    ) -> Result<(), EngineError> {
        self.send_turn_inner(thread_id, prompt, attachments)
            .await
            .map(|_| ())
    }

    async fn send_turn_inner(
        &self,
        thread_id: &str,
        prompt: &str,
        attachments: &[ImageAttachment],
    ) -> Result<TurnDispatchResult, EngineError> {
        if prompt.is_empty() && attachments.is_empty() {
            return Err(EngineError::InvalidParams(
                "prompt must not be empty".to_string(),
            ));
        }
        let (_, canonical_id) = self.canonical_agent_thread_id(thread_id)?;
        let _direct_guard = self.begin_direct_turn_guard(&canonical_id);
        let turn_guard = self.runtime.acquire_thread_turn_lock(&canonical_id).await?;
        self.send_turn_inner_with_guard(&canonical_id, prompt, attachments, None, turn_guard, None)
            .await
    }

    pub(super) async fn send_turn_inner_with_guard(
        &self,
        thread_id: &str,
        prompt: &str,
        attachments: &[ImageAttachment],
        queue_id: Option<String>,
        _turn_guard: tokio::sync::OwnedMutexGuard<()>,
        pre_registered_cancel: Option<StartupCancelGuard>,
    ) -> Result<TurnDispatchResult, EngineError> {
        if prompt.is_empty() && attachments.is_empty() {
            return Err(EngineError::InvalidParams(
                "prompt must not be empty".to_string(),
            ));
        }

        let tid: ThreadId = parse_typed_id(thread_id)
            .ok_or_else(|| EngineError::NotFound(format!("thread {thread_id}")))?;
        let existing_thread = self
            .runtime
            .storage
            .get_thread(&tid)
            .map_err(storage_err)?
            .ok_or_else(|| EngineError::NotFound(format!("thread {thread_id}")))?;
        if existing_thread.kind != ThreadKind::Agent {
            return Err(EngineError::InvalidParams(format!(
                "cannot send agent prompt to a {} thread",
                existing_thread.kind
            )));
        }

        let active_turn_guard = self.begin_active_turn_guard(thread_id);
        let mut startup_cancel = pre_registered_cancel
            .unwrap_or_else(|| StartupCancelGuard::new(Arc::clone(&self.runtime), thread_id));

        let existing_cmd_tx = {
            let state = self.runtime.lock()?;
            state
                .active_acp_sessions
                .get(thread_id)
                .map(|s| s.cmd_tx.clone())
        };
        if let Some(ref cmd_tx) = existing_cmd_tx {
            let (reply_tx, reply_rx) = oneshot::channel();
            if cmd_tx
                .send(SessionListenerCmd::PrepareSolicited { reply_tx })
                .is_ok()
            {
                tokio::select! {
                    biased;
                    _ = startup_cancel.cancelled() => {
                        return Ok(self.finish_startup_cancelled(
                            tid,
                            thread_id,
                            existing_thread.active_leaf_id,
                        ));
                    }
                    _ = reply_rx => {}
                }
            }
        }

        let thread = self
            .runtime
            .storage
            .get_thread(&tid)
            .map_err(storage_err)?
            .ok_or_else(|| EngineError::NotFound(format!("thread {thread_id}")))?;

        let stored_prompt = if prompt.trim().is_empty() && !attachments.is_empty() {
            format!("[{} image attachment(s)]", attachments.len())
        } else {
            prompt.to_string()
        };
        let user_node_id = NodeId::new();
        let user_node = ConversationNode::new(
            user_node_id,
            Some(thread.active_leaf_id),
            AuthorRole::User,
            stored_prompt.clone(),
        );
        self.runtime
            .storage
            .insert_node(&user_node)
            .map_err(storage_err)?;
        self.runtime
            .storage
            .update_thread_leaf(&tid, &user_node_id)
            .map_err(storage_err)?;
        self.runtime
            .storage
            .update_thread_status(&tid, ThreadStatus::Streaming)
            .map_err(storage_err)?;
        {
            let mut state = self.runtime.lock()?;
            state.last_node = Some(user_node_id);
        }
        active_turn_guard.set_user_node_id(user_node_id);
        if let Some(ref cmd_tx) = existing_cmd_tx {
            let _ = cmd_tx.send(SessionListenerCmd::SyncLeaf(user_node_id));
        }

        self.runtime.emit_tui(EngineStreamEvent::UserTurnStarted {
            thread_id: thread_id.to_string(),
            queue_id,
            user_node_id: user_node_id.0.to_string(),
            content: prompt.to_string(),
            attachment_count: attachments.len(),
        });
        if startup_cancel.is_cancelled() {
            return Ok(self.finish_startup_cancelled(tid, thread_id, user_node_id));
        }
        self.runtime
            .capture_pre_turn_snapshot(&thread, user_node_id, thread.active_leaf_id)
            .await;
        self.runtime.emit_tui(EngineStreamEvent::ThreadStatusChanged {
            thread_id: thread_id.to_string(),
            status: "connecting".to_string(),
        });

        let provider_opt = match self
            .runtime
            .driver_registry
            .resolve_runtime_for_thread(&thread, self.runtime.prefs.as_ref())
        {
            Ok(Some(provider)) => provider
                .acp_config(&self.runtime.cwd)
                .map(|cfg| (provider, cfg)),
            Ok(None) => None,
            Err(err) => {
                let msg = err.to_string();
                self.runtime.mark_thread_error(tid, thread_id, &msg);
                return Err(err);
            }
        };
        let Some((provider, cfg)) = provider_opt else {
            let msg = "no ACP agent configured".to_string();
            self.runtime.mark_thread_error(tid, thread_id, &msg);
            return Err(EngineError::Transport(msg));
        };

        let (driver_scope_key, prepared) = tokio::select! {
            biased;
            _ = startup_cancel.cancelled() => {
                return Ok(self.finish_startup_cancelled(tid, thread_id, user_node_id));
            }
            res = self.runtime.prepare_profile_spawn_for_thread(&thread, &cfg) => match res {
                Ok(res) => res,
                Err(err) => {
                    self.runtime
                        .mark_thread_error(tid, thread_id, &err.to_string());
                    return Err(err);
                }
            }
        };

        let (driver, driver_gen, _, _) = tokio::select! {
            biased;
            _ = startup_cancel.cancelled() => {
                return Ok(self.finish_startup_cancelled(tid, thread_id, user_node_id));
            }
            res = provider.ensure_driver(
                &driver_scope_key,
                &prepared.spawn_config,
                self.runtime.driver_registry.next_generation_seq(),
            ) => match res {
                Ok(pair) => pair,
                Err(err) => {
                    self.runtime
                        .mark_thread_error(tid, thread_id, &err.to_string());
                    return Err(err);
                }
            }
        };

        self.runtime.reconcile_stale_scope_sessions(
            &provider.id,
            &driver_scope_key,
            driver_gen,
            thread_id,
        );
        let existing_handle = {
            let state = self.runtime.lock()?;
            state
                .active_acp_sessions
                .get(thread_id)
                .map(|s| ActiveSessionHandle {
                    session_id: s.session_id.clone(),
                    driver_gen: s.driver_gen,
                    supports_image_prompts: s.supports_image_prompts,
                    cmd_tx: s.cmd_tx.clone(),
                })
        };

        let (driver, session_handle, mut outgoing_prompt) = match existing_handle {
            Some(handle) => {
                let is_slash_cmd = prompt.trim_start().starts_with('/');
                let prompt_text = {
                    let mut state = self.runtime.lock()?;
                    let landmarks = state
                        .active_acp_sessions
                        .get_mut(thread_id)
                        .map(|entry| {
                            let has_active_plan = entry.plan_entries.iter().any(|p| {
                                matches!(
                                    p.status,
                                    PlanEntryStatus::Pending | PlanEntryStatus::InProgress
                                )
                            });
                            if !has_active_plan {
                                entry.plan_entries.clear();
                            }
                            if is_slash_cmd {
                                Vec::new()
                            } else {
                                std::mem::take(&mut entry.pending_landmarks)
                            }
                        })
                        .unwrap_or_default();
                    if landmarks.is_empty() {
                        prompt.to_string()
                    } else {
                        format!(
                            "[Joined Context]\n{}\n\n---\n\n{prompt}",
                            landmarks.join("\n\n")
                        )
                    }
                };
                (driver, handle, prompt_text)
            }
            None => {
                tokio::select! {
                    biased;
                    _ = startup_cancel.cancelled() => {
                        return Ok(self.finish_startup_cancelled(tid, thread_id, user_node_id));
                    }
                    res = self.runtime.ensure_acp_session_for_thread(
                        &provider,
                        &cfg,
                        &driver_scope_key,
                        &prepared,
                        tid,
                        thread_id,
                        user_node_id,
                        Some(user_node_id),
                        true,
                    ) => match res {
                        Ok((fresh_driver, handle)) => (fresh_driver, handle, prompt.to_string()),
                        Err(err) => {
                            self.runtime
                                .mark_thread_error(tid, thread_id, &err.to_string());
                            return Err(err);
                        }
                    }
                }
            }
        };

        let mut acp_images: Vec<AcpImageAttachment> = Vec::new();
        if !attachments.is_empty() {
            let mut disk_attachments: Vec<ImageAttachment> = Vec::new();
            for att in attachments {
                if session_handle.supports_image_prompts && is_llm_inline_image_mime(&att.mime_type)
                {
                    let cleaned = strip_base64_data_prefix(&att.data_base64);
                    if cleaned.trim().is_empty() {
                        let msg = "image attachment base64 payload must not be empty".to_string();
                        self.runtime.mark_thread_error(tid, thread_id, &msg);
                        return Err(EngineError::InvalidParams(msg));
                    }
                    acp_images.push(AcpImageAttachment {
                        mime_type: att.mime_type.clone(),
                        data_base64: cleaned.to_string(),
                    });
                } else {
                    disk_attachments.push(att.clone());
                }
            }
            if !disk_attachments.is_empty() {
                let state_dir = self.runtime.state_dir();
                let save_res = tokio::task::spawn_blocking(move || {
                    save_attachments_to_state_dir(&state_dir, &disk_attachments)
                })
                .await
                .map_err(|e| EngineError::Storage(format!("attachment task failed: {e}")))
                .and_then(|r| r);
                let saved_paths = match save_res {
                    Ok(paths) => paths,
                    Err(err) => {
                        self.runtime.mark_thread_error(tid, thread_id, &err.to_string());
                        return Err(err);
                    }
                };
                let mut prefix = String::new();
                for path in saved_paths {
                    prefix.push_str(&format!("[Attached image: {}]\n", path.display()));
                }
                outgoing_prompt = format!("{prefix}{outgoing_prompt}");
            }
        }

        if startup_cancel.is_cancelled() {
            return Ok(self.finish_startup_cancelled(tid, thread_id, user_node_id));
        }

        self.runtime.emit_tui(EngineStreamEvent::ThreadStatusChanged {
            thread_id: thread_id.to_string(),
            status: "waiting".to_string(),
        });

        let (done_tx, mut done_rx) = oneshot::channel();
        let (ack_tx, ack_rx) = oneshot::channel();
        if session_handle
            .cmd_tx
            .send(SessionListenerCmd::StartSolicited {
                user_node_id,
                done_tx,
                ack_tx,
            })
            .is_err()
        {
            let msg = "ACP session listener stopped before prompt dispatch".to_string();
            self.runtime.mark_thread_error(tid, thread_id, &msg);
            return Err(EngineError::Transport(msg));
        }
        let ack_res = tokio::select! {
            biased;
            _ = startup_cancel.cancelled() => {
                let (abort_ack_tx, abort_ack_rx) = oneshot::channel();
                if session_handle
                    .cmd_tx
                    .send(SessionListenerCmd::AbortSolicited {
                        ack_tx: abort_ack_tx,
                    })
                    .is_ok()
                {
                    let _ = abort_ack_rx.await;
                }
                return Ok(self.finish_startup_cancelled(tid, thread_id, user_node_id));
            }
            res = ack_rx => res,
        };
        if ack_res.is_err() {
            if startup_cancel.is_cancelled() {
                return Ok(self.finish_startup_cancelled(tid, thread_id, user_node_id));
            }
            let msg = "ACP session listener stopped before prompt dispatch".to_string();
            self.runtime.mark_thread_error(tid, thread_id, &msg);
            return Err(EngineError::Transport(msg));
        }
        let (force_abort_tx, mut force_abort_rx) = watch::channel(false);
        let (done_watch_tx, done_watch_rx) = watch::channel(false);
        let in_flight_seq = self.runtime.in_flight_turns.register(
            thread_id,
            force_abort_tx,
            done_watch_rx,
        );
        let _in_flight_guard = InFlightTurnGuard {
            runtime: Arc::clone(&self.runtime),
            thread_id: thread_id.to_string(),
            seq: in_flight_seq,
            turn_guard: Some(_turn_guard),
            active_turn_guard: Some(active_turn_guard),
            done_tx: done_watch_tx,
        };
        if startup_cancel.clear_and_check_cancelled() {
            let (abort_ack_tx, abort_ack_rx) = oneshot::channel();
            if session_handle
                .cmd_tx
                .send(SessionListenerCmd::AbortSolicited {
                    ack_tx: abort_ack_tx,
                })
                .is_ok()
            {
                let _ = abort_ack_rx.await;
            }
            return Ok(self.finish_startup_cancelled(tid, thread_id, user_node_id));
        }

        let driver_for_submit = Arc::clone(&driver);
        let session_id_for_submit = session_handle.session_id.clone();
        let prompt_for_submit = outgoing_prompt;
        let images_for_submit = acp_images;
        // Detach via tokio::spawn so dropping the JoinHandle in select! never cancels submit_prompt mid-RPC.
        let mut submit_handle = tokio::spawn(async move {
            if images_for_submit.is_empty() {
                driver_for_submit
                    .submit_prompt(&session_id_for_submit, &prompt_for_submit)
                    .await
            } else {
                driver_for_submit
                    .submit_prompt_with_images(
                        &session_id_for_submit,
                        &prompt_for_submit,
                        &images_for_submit,
                    )
                    .await
            }
        });

        let submit_res = match tokio::select! {
            res = &mut submit_handle => SubmitOutcome::SubmitFinished(match res {
                Ok(Ok(())) => Ok(()),
                Ok(Err(err)) => Err(err.to_string()),
                Err(join_err) => Err(format!("ACP submit task failed: {join_err}")),
            }),
            done = &mut done_rx => match done {
                Ok(res) => SubmitOutcome::TurnFinished(res),
                Err(_) => SubmitOutcome::StreamClosed,
            },
            _ = wait_force_abort(&mut force_abort_rx) => SubmitOutcome::ForceAborted,
        } {
            SubmitOutcome::SubmitFinished(res) => res,
            SubmitOutcome::TurnFinished(Ok(leaf_id)) => {
                return Ok(TurnDispatchResult {
                    node_id: leaf_id.0.to_string(),
                });
            }
            SubmitOutcome::TurnFinished(Err(err)) => return Err(err),
            SubmitOutcome::StreamClosed => {
                let msg = "ACP session listener closed before PromptCompleted".to_string();
                self.runtime.mark_thread_error(tid, thread_id, &msg);
                return Err(EngineError::Transport(msg));
            }
            SubmitOutcome::ForceAborted => {
                return self
                    .abort_hung_turn(
                        tid,
                        thread_id,
                        user_node_id,
                        &session_handle,
                        &mut submit_handle,
                        &mut done_rx,
                    )
                    .await;
            }
        };

        if let Err(err) = submit_res {
            if *force_abort_rx.borrow() {
                return self
                    .abort_hung_turn(
                        tid,
                        thread_id,
                        user_node_id,
                        &session_handle,
                        &mut submit_handle,
                        &mut done_rx,
                    )
                    .await;
            }
            let invalidated = provider
                .invalidate_driver_if_dead(
                    &driver_scope_key,
                    &driver,
                    session_handle.driver_gen,
                    &self.runtime.state,
                )
                .await;
            for tid in invalidated {
                self.runtime.reconcile_parent_idle(&tid, true);
            }
            let (abort_ack_tx, abort_ack_rx) = oneshot::channel();
            let already_emitted = if session_handle
                .cmd_tx
                .send(SessionListenerCmd::AbortSolicited {
                    ack_tx: abort_ack_tx,
                })
                .is_ok()
            {
                abort_ack_rx.await.unwrap_or(false)
            } else {
                false
            };
            let msg = format!("ACP submit_prompt failed: {err}");
            if !already_emitted {
                self.runtime.mark_thread_error(tid, thread_id, &msg);
            }
            return Err(EngineError::Transport(msg));
        }

        tokio::select! {
            done = &mut done_rx => match done {
                Ok(Ok(leaf_id)) => Ok(TurnDispatchResult {
                    node_id: leaf_id.0.to_string(),
                }),
                Ok(Err(err)) => Err(err),
                Err(_) => {
                    let invalidated = provider
                        .invalidate_driver_if_dead(
                            &driver_scope_key,
                            &driver,
                            session_handle.driver_gen,
                            &self.runtime.state,
                        )
                        .await;
                    for tid in invalidated {
                        self.runtime.reconcile_parent_idle(&tid, true);
                    }
                    let msg = "ACP stream closed before PromptCompleted".to_string();
                    self.runtime.mark_thread_error(tid, thread_id, &msg);
                    Err(EngineError::Transport(msg))
                }
            },
            _ = wait_force_abort(&mut force_abort_rx) => {
                self.abort_hung_turn(
                    tid,
                    thread_id,
                    user_node_id,
                    &session_handle,
                    &mut submit_handle,
                    &mut done_rx,
                )
                .await
            }
        }
    }

    async fn abort_hung_turn(
        &self,
        tid: ThreadId,
        thread_id: &str,
        user_node_id: NodeId,
        session_handle: &ActiveSessionHandle,
        submit_handle: &mut tokio::task::JoinHandle<Result<(), grein_acp::AgentDriverError>>,
        done_rx: &mut oneshot::Receiver<Result<NodeId, EngineError>>,
    ) -> Result<TurnDispatchResult, EngineError> {
        let try_recv_done = |rx: &mut oneshot::Receiver<Result<NodeId, EngineError>>| match rx.try_recv() {
            Ok(Ok(leaf_id)) => Some(Ok(TurnDispatchResult { node_id: leaf_id.0.to_string() })),
            Ok(Err(err)) => Some(Err(err)),
            Err(_) => None,
        };
        if let Some(res) = try_recv_done(done_rx) {
            return res;
        }
        submit_handle.abort();
        if let Ok(mut state) = self.runtime.lock() {
            EngineRuntime::prune_pending_permissions_locked(&mut state, Some(thread_id), Some(&session_handle.session_id));
        }
        let (abort_ack_tx, abort_ack_rx) = oneshot::channel();
        let already_emitted = if session_handle.cmd_tx.send(SessionListenerCmd::CancelSolicited { ack_tx: abort_ack_tx }).is_ok() {
            tokio::time::timeout(Duration::from_millis(500), abort_ack_rx).await.ok().and_then(Result::ok).unwrap_or(false)
        } else {
            false
        };
        if let Some(res) = try_recv_done(done_rx) {
            return res;
        }
        if !already_emitted {
            self.runtime.invalidate_wedged_session(thread_id, &session_handle.session_id, session_handle.driver_gen).await;
            return Ok(self.finish_startup_cancelled(tid, thread_id, user_node_id));
        }
        self.runtime.reconcile_parent_idle(thread_id, true);
        Ok(TurnDispatchResult { node_id: user_node_id.0.to_string() })
    }

    pub(super) async fn resolve_permission(
        &self,
        decision: PermissionDecisionPayload,
    ) -> Result<EngineEvent, EngineError> {
        let pending = {
            let mut state = self.runtime.lock()?;
            state.pending_permissions.remove(&decision.request_id)
        };
        let Some(record) = pending else {
            return Err(EngineError::NotFound(format!(
                "pending permission request {}",
                decision.request_id
            )));
        };
        let policy_gate = record
            .policy_gate
            .as_ref()
            .cloned()
            .or_else(|| self.runtime.resolve_policy_port_for_thread_str(&record.thread_id));
        if let Some(policy) = policy_gate.as_ref() {
            if let Some(recorded) = policy_decision_to_record(&decision) {
                policy.record_decision(
                    &AcpSessionId::new(&record.session_id),
                    &AcpThreadId::new(&record.thread_id),
                    &record.request,
                    recorded,
                );
            }
        }
        let option_id = select_permission_option_for_payload(&record.options, &decision);
        record
            .driver
            .respond_permission(record.json_rpc_id, Some(&option_id))
            .await
            .map_err(|e| EngineError::Transport(format!("respond_permission failed: {e}")))?;
        self.runtime.span_collector.on_permission_resolved(&record.thread_id, &decision.request_id, decision.allow, decision.scope);
        if decision.allow {
            self.send_permission_listener_cmd(
                &record.thread_id,
                &record.session_id,
                SessionListenerCmd::RestoreWaitingAfterPermission {
                    session_id: record.session_id.clone(),
                },
            );
        } else {
            self.send_permission_listener_cmd(
                &record.thread_id,
                &record.session_id,
                SessionListenerCmd::RearmUnsolicitedAfterPermission {
                    session_id: record.session_id.clone(),
                },
            );
        }
        Ok(EngineEvent::PermissionResolved {
            request_id: decision.request_id,
            allow: decision.allow,
        })
    }

    fn finish_startup_cancelled(
        &self,
        tid: ThreadId,
        thread_id: &str,
        user_node_id: NodeId,
    ) -> TurnDispatchResult {
        let _ = self
            .runtime
            .storage
            .update_thread_status(&tid, ThreadStatus::Idle);
        self.runtime.emit_tui(EngineStreamEvent::TurnCancelled {
            thread_id: thread_id.to_string(),
            stop_reason: Some("cancelled".to_string()),
            billed_tokens: None,
        });
        self.runtime.emit_tui(EngineStreamEvent::ThreadStatusChanged {
            thread_id: thread_id.to_string(),
            status: "idle".to_string(),
        });
        self.runtime.reconcile_parent_idle(thread_id, true);
        TurnDispatchResult {
            node_id: user_node_id.0.to_string(),
        }
    }

    fn send_permission_listener_cmd(
        &self,
        thread_id: &str,
        session_id: &str,
        cmd: SessionListenerCmd,
    ) {
        if self.runtime.startup_cancels.is_cancelled(thread_id) {
            return;
        }
        let cmd_tx = self.runtime.lock().ok().and_then(|state| {
            state
                .active_acp_sessions
                .get(thread_id)
                .filter(|s| s.session_id == session_id)
                .map(|s| s.cmd_tx.clone())
        });
        if let Some(tx) = cmd_tx {
            let _ = tx.send(cmd);
        }
    }

    pub(super) async fn cancel_acp_session_only(&self, thread_id: &str) -> Result<(), EngineError> {
        if self.runtime.startup_cancels.trigger(thread_id) {
            self.runtime.span_collector.on_cancel_requested(thread_id);
            self.runtime.reconcile_parent_idle(thread_id, true);
            return Ok(());
        }
        let (session_info, drained_perms, listener_cmd_tx) = {
            let mut state = self.runtime.lock()?;
            let session_info = state.active_acp_sessions.get(thread_id).map(|s| {
                (
                    s.session_id.clone(),
                    s.provider_id.clone(),
                    s.driver_scope_key.clone(),
                    s.cmd_tx.clone(),
                )
            });
            let sid_opt = session_info.as_ref().map(|(sid, _, _, _)| sid.clone());
            let cmd_tx = session_info.as_ref().map(|(_, _, _, tx)| tx.clone());
            let keys: Vec<String> = state
                .pending_permissions
                .iter()
                .filter(|(_, rec)| {
                    rec.thread_id == thread_id
                        || sid_opt.as_deref() == Some(rec.session_id.as_str())
                })
                .map(|(k, _)| k.clone())
                .collect();
            let mut drained = Vec::with_capacity(keys.len());
            for k in keys {
                if let Some(rec) = state.pending_permissions.remove(&k) {
                    drained.push(rec);
                }
            }
            (
                session_info.map(|(sid, pid, scope, _)| (sid, pid, scope)),
                drained,
                cmd_tx,
            )
        };
        let in_flight = self.runtime.in_flight_turns.get(thread_id);
        if session_info.is_some() || in_flight.is_some() {
            self.runtime.span_collector.on_cancel_requested(thread_id);
        }
        for rec in drained_perms {
            let _ = rec.driver.respond_permission(rec.json_rpc_id, None).await;
        }
        if session_info.is_none() && in_flight.is_none() && listener_cmd_tx.is_none() {
            if let Some(tid) = parse_typed_id::<ThreadId>(thread_id) {
                if let Some(thread) = self
                    .runtime
                    .storage
                    .get_thread(&tid)
                    .map_err(storage_err)?
                {
                    if !matches!(thread.status, ThreadStatus::Idle | ThreadStatus::Error) {
                        let canonical_id = tid.0.to_string();
                        self.runtime
                            .storage
                            .update_thread_status(&tid, ThreadStatus::Idle)
                            .map_err(storage_err)?;
                        self.runtime
                            .emit_tui(EngineStreamEvent::ThreadStatusChanged {
                                thread_id: canonical_id.clone(),
                                status: "idle".to_string(),
                            });
                        self.runtime.emit_tui(EngineStreamEvent::TurnCancelled {
                            thread_id: canonical_id,
                            stop_reason: Some("cancelled".to_string()),
                            billed_tokens: None,
                        });
                    }
                }
            }
            self.runtime.reconcile_parent_idle(thread_id, true);
            return Ok(());
        }
        self.runtime.reconcile_parent_idle(thread_id, true);
        let grace = self.runtime.in_flight_turns.grace_timeout();
        let mut cancel_err: Option<EngineError> = None;
        if let Some((sid, provider_id, driver_scope_key)) = session_info {
            if let Some(provider) = self.runtime.driver_registry.get(&provider_id) {
                match tokio::time::timeout(grace, provider.cancel_session(&driver_scope_key, &sid))
                    .await
                {
                    Ok(Ok(())) => {}
                    Ok(Err(err)) => cancel_err = Some(err),
                    Err(_) => {}
                }
            }
        }
        if let Some(mut handle) = in_flight {
            if !*handle.done_watch.borrow()
                && tokio::time::timeout(grace, handle.done_watch.wait_for(|done| *done))
                    .await
                    .is_err()
            {
                let _ = handle.force_abort_tx.send(true);
                let _ = tokio::time::timeout(
                    Duration::from_secs(1),
                    handle.done_watch.wait_for(|done| *done),
                )
                .await;
            }
        } else if let Some(tx) = listener_cmd_tx {
            let _ = tx.send(SessionListenerCmd::CancelUnsolicited);
        }
        self.runtime.reconcile_parent_idle(thread_id, true);
        if let Some(err) = cancel_err {
            return Err(err);
        }
        Ok(())
    }

    pub(super) async fn cancel_turn(&self, thread_id: &str) -> Result<(), EngineError> {
        let canonical_id = parse_typed_id::<ThreadId>(thread_id)
            .map(|tid| tid.0.to_string())
            .unwrap_or_else(|| thread_id.to_string());
        if let Some(ev) = self.runtime.turn_queues.pause_on_cancel(&canonical_id) {
            self.runtime.emit_tui(ev);
        }
        self.cancel_acp_session_only(&canonical_id).await
    }
}
