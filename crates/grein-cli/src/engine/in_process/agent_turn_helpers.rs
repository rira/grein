use std::path::Path;
use std::time::Duration;

use grein_acp::{PermissionDecision, SessionId as AcpSessionId, ThreadId as AcpThreadId};
use grein_core::model::{NodeId, ThreadId, ThreadStatus};
use grein_core::port::dto::{EngineStreamEvent, ImageAttachment, PermissionDecisionScope};
use tokio::sync::oneshot;

use super::super::types::{
    decode_base64, image_extension_for_mime, parse_typed_id, select_permission_option_for_payload,
    storage_err, EngineError, EngineEvent, PermissionDecisionPayload, TurnDispatchResult,
};
use super::agent_turn_service::AgentTurnService;
use super::{ActiveSessionHandle, SessionListenerCmd};

pub(super) fn is_llm_inline_image_mime(mime_type: &str) -> bool {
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

pub(super) fn save_attachments_to_state_dir(
    state_dir: &Path,
    attachments: &[ImageAttachment],
) -> Result<Vec<std::path::PathBuf>, EngineError> {
    use std::io::Write;
    let dir = state_dir.join("attachments");
    grein_core::paths::ensure_private_dir(&dir).map_err(|e| {
        EngineError::Storage(format!(
            "failed to create attachments dir {}: {e}",
            dir.display()
        ))
    })?;
    let mut paths = Vec::with_capacity(attachments.len());
    for att in attachments {
        let bytes = decode_base64(&att.data_base64)?;
        let file_path = dir.join(format!(
            "{}.{}",
            NodeId::new().0,
            image_extension_for_mime(&att.mime_type)
        ));
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        }
        let mut file = opts.open(&file_path).map_err(|e| {
            EngineError::Storage(format!(
                "failed to create attachment {}: {e}",
                file_path.display()
            ))
        })?;
        file.write_all(&bytes).map_err(|e| {
            EngineError::Storage(format!(
                "failed to write attachment {}: {e}",
                file_path.display()
            ))
        })?;
        paths.push(file_path);
    }
    Ok(paths)
}

impl AgentTurnService {
    pub(super) async fn await_abort_solicited(
        &self,
        thread_id: &str,
        session_handle: &ActiveSessionHandle,
        abort_ack_rx: oneshot::Receiver<bool>,
    ) -> bool {
        match tokio::time::timeout(
            super::listener_meta::LISTENER_CANCEL_ACK_TIMEOUT,
            abort_ack_rx,
        )
        .await
        {
            Ok(Ok(already_emitted)) => already_emitted,
            Ok(Err(_)) => false,
            Err(_) => {
                tracing::warn!(
                    thread_id,
                    session_id = %session_handle.session_id,
                    timeout_ms = super::listener_meta::LISTENER_CANCEL_ACK_TIMEOUT.as_millis() as u64,
                    "AbortSolicited ack timed out; invalidating wedged session"
                );
                self.runtime
                    .invalidate_wedged_session(
                        thread_id,
                        &session_handle.session_id,
                        session_handle.driver_gen,
                    )
                    .await;
                false
            }
        }
    }

    pub(super) async fn cancel_before_send_turn(
        &self,
        tid: ThreadId,
        thread_id: &str,
        user_node_id: NodeId,
        session_handle: &ActiveSessionHandle,
        done_rx: &mut oneshot::Receiver<Result<NodeId, EngineError>>,
    ) -> Result<TurnDispatchResult, EngineError> {
        if let Ok(Ok(leaf_id)) = done_rx.try_recv() {
            return Ok(TurnDispatchResult {
                node_id: leaf_id.0.to_string(),
            });
        }
        let drained_perms = self
            .runtime
            .lock()
            .map(|mut state| {
                super::listener_meta::drain_pending_permissions_for_thread(
                    &mut state,
                    thread_id,
                    Some(&session_handle.session_id),
                )
            })
            .unwrap_or_default();
        if let Some(task) = super::listener_meta::cancel_drained_permissions(
            &self.runtime,
            thread_id,
            drained_perms,
        ) {
            if let Err(err) = task.await {
                tracing::warn!(error = %err, "permission cancel task failed during cancel_before_send_turn");
            }
        }
        let (abort_ack_tx, abort_ack_rx) = oneshot::channel();
        let ack_result = if session_handle
            .cmd_tx
            .send(SessionListenerCmd::CancelSolicited {
                ack_tx: abort_ack_tx,
            })
            .is_ok()
        {
            tokio::time::timeout(
                super::listener_meta::LISTENER_CANCEL_ACK_TIMEOUT,
                abort_ack_rx,
            )
            .await
        } else {
            Ok(Ok(false))
        };
        if let Ok(Ok(leaf_id)) = done_rx.try_recv() {
            return Ok(TurnDispatchResult {
                node_id: leaf_id.0.to_string(),
            });
        }
        match ack_result {
            Ok(Ok(true)) => {
                self.runtime.reconcile_parent_idle(thread_id, true);
                Ok(TurnDispatchResult {
                    node_id: user_node_id.0.to_string(),
                })
            }
            Ok(Ok(false)) | Ok(Err(_)) => {
                Ok(self.finish_startup_cancelled(tid, thread_id, user_node_id))
            }
            Err(_) => {
                self.runtime
                    .invalidate_wedged_session(
                        thread_id,
                        &session_handle.session_id,
                        session_handle.driver_gen,
                    )
                    .await;
                Ok(self.finish_startup_cancelled(tid, thread_id, user_node_id))
            }
        }
    }

    pub(super) async fn abort_hung_turn<T>(
        &self,
        tid: ThreadId,
        thread_id: &str,
        user_node_id: NodeId,
        session_handle: &ActiveSessionHandle,
        submit_handle: &mut tokio::task::JoinHandle<T>,
        done_rx: &mut oneshot::Receiver<Result<NodeId, EngineError>>,
    ) -> Result<TurnDispatchResult, EngineError> {
        let try_recv_done =
            |rx: &mut oneshot::Receiver<Result<NodeId, EngineError>>| match rx.try_recv() {
                Ok(Ok(leaf_id)) => Some(Ok(TurnDispatchResult {
                    node_id: leaf_id.0.to_string(),
                })),
                Ok(Err(err)) => Some(Err(err)),
                Err(_) => None,
            };
        if let Some(res) = try_recv_done(done_rx) {
            return res;
        }
        submit_handle.abort();
        let drained_perms = self
            .runtime
            .lock()
            .map(|mut state| {
                super::listener_meta::drain_pending_permissions_for_thread(
                    &mut state,
                    thread_id,
                    Some(&session_handle.session_id),
                )
            })
            .unwrap_or_default();
        if let Some(task) = super::listener_meta::cancel_drained_permissions(
            &self.runtime,
            thread_id,
            drained_perms,
        ) {
            if let Err(err) = task.await {
                tracing::warn!(error = %err, "permission cancel task failed during abort_hung_turn");
            }
        }
        let (abort_ack_tx, abort_ack_rx) = oneshot::channel();
        let already_emitted = if session_handle
            .cmd_tx
            .send(SessionListenerCmd::CancelSolicited {
                ack_tx: abort_ack_tx,
            })
            .is_ok()
        {
            tokio::time::timeout(
                super::listener_meta::LISTENER_CANCEL_ACK_TIMEOUT,
                abort_ack_rx,
            )
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or(false)
        } else {
            false
        };
        if let Some(res) = try_recv_done(done_rx) {
            return res;
        }
        if !already_emitted {
            self.runtime
                .invalidate_wedged_session(
                    thread_id,
                    &session_handle.session_id,
                    session_handle.driver_gen,
                )
                .await;
            return Ok(self.finish_startup_cancelled(tid, thread_id, user_node_id));
        }
        self.runtime.reconcile_parent_idle(thread_id, true);
        Ok(TurnDispatchResult {
            node_id: user_node_id.0.to_string(),
        })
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
        let policy_gate = record.policy_gate.as_ref().cloned().or_else(|| {
            self.runtime
                .resolve_policy_port_for_thread_str(&record.thread_id)
        });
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
        self.runtime
            .in_flight_turns
            .touch_activity(&record.thread_id);
        self.runtime.span_collector.on_permission_resolved(
            &record.thread_id,
            &decision.request_id,
            decision.allow,
            decision.scope,
        );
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

    pub(super) fn finish_startup_cancelled(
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
        self.runtime
            .emit_tui(EngineStreamEvent::ThreadStatusChanged {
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
        let _ = self.runtime.options_preempts.trigger(thread_id);
        if self.runtime.startup_cancels.trigger(thread_id) {
            let drained_perms = self
                .runtime
                .lock()
                .map(|mut state| {
                    let sid_opt = state
                        .active_acp_sessions
                        .get(thread_id)
                        .map(|s| s.session_id.clone());
                    super::listener_meta::drain_pending_permissions_for_thread(
                        &mut state,
                        thread_id,
                        sid_opt.as_deref(),
                    )
                })
                .unwrap_or_default();
            self.runtime.span_collector.on_cancel_requested(thread_id);
            if let Some(task) = super::listener_meta::cancel_drained_permissions(
                &self.runtime,
                thread_id,
                drained_perms,
            ) {
                if let Err(err) = task.await {
                    tracing::warn!(error = %err, "permission cancel task failed during startup cancel");
                }
            }
            self.runtime.reconcile_parent_idle(thread_id, true);
            return Ok(());
        }
        let (session_info, drained_perms, listener_cmd_tx) = {
            let mut state = self.runtime.lock()?;
            let session_info = state.active_acp_sessions.get(thread_id).map(|s| {
                (
                    s.session_id.clone(),
                    s.driver_gen,
                    s.provider_id.clone(),
                    s.driver_scope_key.clone(),
                    s.cmd_tx.clone(),
                )
            });
            let sid_opt = session_info.as_ref().map(|(sid, _, _, _, _)| sid.clone());
            let cmd_tx = session_info.as_ref().map(|(_, _, _, _, tx)| tx.clone());
            let drained = super::listener_meta::drain_pending_permissions_for_thread(
                &mut state,
                thread_id,
                sid_opt.as_deref(),
            );
            (
                session_info.map(|(sid, dgen, pid, scope, _)| (sid, dgen, pid, scope)),
                drained,
                cmd_tx,
            )
        };
        let in_flight = self.runtime.in_flight_turns.get(thread_id);
        if session_info.is_some() || in_flight.is_some() {
            self.runtime.span_collector.on_cancel_requested(thread_id);
        }
        if let Some(task) = super::listener_meta::cancel_drained_permissions(
            &self.runtime,
            thread_id,
            drained_perms,
        ) {
            if let Err(err) = task.await {
                tracing::warn!(error = %err, "permission cancel task failed during cancel_acp_session_only");
            }
        }
        if session_info.is_none() && in_flight.is_none() && listener_cmd_tx.is_none() {
            if let Some(tid) = parse_typed_id::<ThreadId>(thread_id) {
                if let Some(thread) = self.runtime.storage.get_thread(&tid).map_err(storage_err)? {
                    let canonical_id = tid.0.to_string();
                    if !matches!(thread.status, ThreadStatus::Idle | ThreadStatus::Error) {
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
                    } else {
                        let status = if thread.status == ThreadStatus::Error {
                            "error"
                        } else {
                            "idle"
                        };
                        self.runtime
                            .emit_tui(EngineStreamEvent::ThreadStatusChanged {
                                thread_id: canonical_id,
                                status: status.to_string(),
                            });
                    }
                }
            }
            self.runtime.reconcile_parent_idle(thread_id, true);
            return Ok(());
        }
        self.runtime.reconcile_parent_idle(thread_id, true);
        let grace = self.runtime.in_flight_turns.grace_timeout();
        let captured_session_id = session_info.as_ref().map(|(sid, _, _, _)| sid.clone());
        let cancelled_before_dispatch = in_flight
            .as_ref()
            .is_some_and(|h| h.try_cancel_before_dispatch());
        let mut cancel_err: Option<EngineError> = None;
        let mut cancel_failed_or_timed_out = false;
        if !cancelled_before_dispatch {
            if let Some((sid, driver_gen, provider_id, driver_scope_key)) = session_info {
                if let Some(provider) = self.runtime.driver_registry.get(&provider_id) {
                    match tokio::time::timeout(
                        grace,
                        provider.cancel_session(&driver_scope_key, &sid, driver_gen),
                    )
                    .await
                    {
                        Ok(Ok(())) => {}
                        Ok(Err(err)) => {
                            cancel_err = Some(err);
                            cancel_failed_or_timed_out = true;
                        }
                        Err(_) => {
                            cancel_failed_or_timed_out = true;
                        }
                    }
                }
            }
        }
        if let Some(mut handle) = in_flight {
            let post_abort_wait = super::listener_meta::PERMISSION_CANCEL_TIMEOUT
                + super::listener_meta::LISTENER_CANCEL_ACK_TIMEOUT
                + Duration::from_secs(1);
            if !*handle.done_watch.borrow() {
                let need_force_abort = cancelled_before_dispatch
                    || cancel_failed_or_timed_out
                    || tokio::time::timeout(grace, handle.done_watch.wait_for(|done| *done))
                        .await
                        .is_err();
                if need_force_abort {
                    let _ = handle.force_abort_tx.send(true);
                    let waited_done = matches!(
                        tokio::time::timeout(
                            post_abort_wait,
                            handle.done_watch.wait_for(|done| *done),
                        )
                        .await,
                        Ok(Ok(_))
                    );
                    if waited_done || *handle.done_watch.borrow() {
                        cancel_err = None;
                    }
                }
            }
        } else if let Some(tx) = listener_cmd_tx {
            let (ack_tx, ack_rx) = tokio::sync::oneshot::channel();
            let acked = if tx
                .send(SessionListenerCmd::CancelUnsolicited { ack_tx })
                .is_ok()
            {
                tokio::time::timeout(super::listener_meta::LISTENER_CANCEL_ACK_TIMEOUT, ack_rx)
                    .await
                    .is_ok_and(|res| res.is_ok())
            } else {
                false
            };
            if !acked {
                if let Ok(Some(_thread_guard)) = self.runtime.thread_locks.try_acquire(thread_id) {
                    let same_session = self.runtime.lock().ok().is_some_and(|state| {
                        state
                            .active_acp_sessions
                            .get(thread_id)
                            .is_some_and(|entry| {
                                captured_session_id.as_deref() == Some(entry.session_id.as_str())
                            })
                    });
                    let no_in_flight = self.runtime.in_flight_turns.get(thread_id).is_none();
                    let queue_idle = !self.runtime.turn_queues.is_thread_busy(thread_id);
                    if same_session && no_in_flight && queue_idle {
                        super::listener_unsolicited::emit_idle_reconcile_status(
                            &self.runtime,
                            thread_id,
                        );
                    }
                }
            }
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
