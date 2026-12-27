use std::sync::Arc;

use grein_acp::AcpImageAttachment;
use grein_core::model::{AuthorRole, ConversationNode, NodeId, ThreadId, ThreadKind, ThreadStatus};
use grein_core::port::dto::{EngineStreamEvent, ImageAttachment, PlanEntryStatus};
use tokio::sync::{oneshot, watch};

use super::super::types::{
    parse_typed_id, storage_err, strip_base64_data_prefix, EngineError, TurnDispatchResult,
};
use super::agent_turn_helpers::{is_llm_inline_image_mime, save_attachments_to_state_dir};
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
        self.runtime
            .emit_tui(EngineStreamEvent::ThreadStatusChanged {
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
                        self.runtime
                            .mark_thread_error(tid, thread_id, &err.to_string());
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

        self.runtime
            .emit_tui(EngineStreamEvent::ThreadStatusChanged {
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
        let in_flight_seq =
            self.runtime
                .in_flight_turns
                .register(thread_id, force_abort_tx, done_watch_rx);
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
}
