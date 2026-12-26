use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use tokio::sync::{mpsc, Semaphore};
use tokio::task::JoinHandle;

use super::lock;
use super::parser::{
    build_prompt_completed, extract_parent_session_id, format_rpc_error, parse_permission_request,
    translate_session_update,
};
use super::protocol::{
    DriverEvent, JsonRpcError, JsonRpcMessage, JsonRpcResponse, JSONRPC_VERSION,
};
use super::rpc_client::RpcClient;
use super::session_router::SessionRouter;

const FALLBACK_REPLY_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_INFLIGHT_FALLBACK_REPLIES: usize = 64;

pub(super) fn track_task_if_open(
    tasks: &Arc<Mutex<Vec<JoinHandle<()>>>>,
    rpc_client: &RpcClient,
    handle: JoinHandle<()>,
) -> bool {
    let mut guard = lock(tasks);
    if rpc_client.is_shut_down() {
        handle.abort();
        return false;
    }
    guard.retain(|h| !h.is_finished());
    guard.push(handle);
    true
}

fn fail_pending_waiters(rpc_client: &RpcClient, router: &SessionRouter, message: &str) {
    let pending = rpc_client.take_all_pending();
    if pending.is_empty() {
        router.broadcast_error(message.to_string());
        return;
    }
    for entry in pending {
        if let Some(session_id) = entry.persistent_prompt_session {
            router.dispatch_to_persistent(
                &session_id,
                DriverEvent::Error {
                    session_id: Some(session_id.clone()),
                    message: message.to_string(),
                },
            );
        }
        let _ = entry.tx.send(Err(message.to_string()));
    }
}

fn enqueue_fallback_reply(
    rpc_client: &Arc<RpcClient>,
    msg: JsonRpcMessage,
    limiter: &Arc<Semaphore>,
    background_tasks: &Arc<Mutex<Vec<JoinHandle<()>>>>,
    context: &'static str,
) {
    let Some(sender) = lock(rpc_client.sender_handle()).clone() else {
        tracing::debug!(context, "sender closed before enqueueing fallback reply");
        return;
    };
    match sender.try_send(msg) {
        Ok(()) => {}
        Err(mpsc::error::TrySendError::Closed(_)) => {
            tracing::debug!(
                context,
                "stdin channel closed before enqueueing fallback reply"
            );
        }
        Err(mpsc::error::TrySendError::Full(msg)) => {
            let Ok(permit) = Arc::clone(limiter).try_acquire_owned() else {
                tracing::warn!(
                    context,
                    "dropping fallback reply: stdin full and fallback reply limit reached"
                );
                return;
            };
            let handle = tokio::spawn(async move {
                let _permit = permit;
                match tokio::time::timeout(FALLBACK_REPLY_TIMEOUT, sender.send(msg)).await {
                    Ok(Ok(())) => {}
                    Ok(Err(_)) => {
                        tracing::debug!(context, "stdin channel closed during fallback reply");
                    }
                    Err(_) => {
                        tracing::warn!(context, "timed out delivering fallback reply to stdin");
                    }
                }
            });
            let _ = track_task_if_open(background_tasks, rpc_client, handle);
        }
    }
}

pub(super) async fn pump(
    mut messages: mpsc::Receiver<JsonRpcMessage>,
    rpc: Weak<RpcClient>,
    router: SessionRouter,
    background_tasks: Arc<Mutex<Vec<JoinHandle<()>>>>,
) {
    let fallback_limiter = Arc::new(Semaphore::new(MAX_INFLIGHT_FALLBACK_REPLIES));
    while let Some(msg) = messages.recv().await {
        let Some(rpc_client) = rpc.upgrade() else {
            break;
        };
        match msg {
            JsonRpcMessage::Notification(n) => {
                if let Some((session_id, event)) = translate_session_update(&n) {
                    router.dispatch(&session_id, event);
                }
            }
            JsonRpcMessage::Request(req) => {
                if let Some((session_id, event)) = parse_permission_request(&req) {
                    let parent_hint = extract_parent_session_id(&req);
                    if router
                        .dispatch_permission(&session_id, parent_hint.as_deref(), event)
                        .is_err()
                    {
                        tracing::warn!(
                            session_id = %session_id,
                            parent_hint = ?parent_hint,
                            request_id = %req.id,
                            "auto-cancelling unrouted permission request"
                        );
                        let reply = JsonRpcMessage::Response(JsonRpcResponse {
                            jsonrpc: JSONRPC_VERSION.to_string(),
                            id: req.id,
                            result: serde_json::json!({
                                "outcome": {
                                    "outcome": "cancelled",
                                }
                            }),
                        });
                        enqueue_fallback_reply(
                            &rpc_client,
                            reply,
                            &fallback_limiter,
                            &background_tasks,
                            "cancelled unrouted permission request",
                        );
                    }
                } else {
                    tracing::debug!("unsupported server-initiated request: {}", req.method);
                    let reply = JsonRpcMessage::Error(JsonRpcError {
                        jsonrpc: JSONRPC_VERSION.to_string(),
                        id: Some(req.id),
                        error: serde_json::json!({
                            "code": -32601,
                            "message": "Method not found",
                        }),
                    });
                    enqueue_fallback_reply(
                        &rpc_client,
                        reply,
                        &fallback_limiter,
                        &background_tasks,
                        "JSON-RPC Method not found error",
                    );
                }
            }
            JsonRpcMessage::Response(resp) => {
                if let Some(id) = resp.id.as_u64() {
                    if let Some(pending) = rpc_client.take_pending(id) {
                        if let Some(session_id) = pending.persistent_prompt_session {
                            let completed = build_prompt_completed(&session_id, &resp.result);
                            router.dispatch_to_persistent(&session_id, completed);
                        }
                        let _ = pending.tx.send(Ok(resp.result));
                    }
                } else {
                    let message = format!(
                        "received JSON-RPC response with non-u64 id: {}",
                        resp.id
                    );
                    tracing::warn!("{message}");
                    fail_pending_waiters(&rpc_client, &router, &message);
                }
            }
            JsonRpcMessage::Error(err) => {
                let message = format_rpc_error(&err.error);
                if let Some(id) = err.id.as_ref().and_then(|v| v.as_u64()) {
                    if let Some(pending) = rpc_client.take_pending(id) {
                        if let Some(session_id) = pending.persistent_prompt_session {
                            router.dispatch_to_persistent(
                                &session_id,
                                DriverEvent::Error {
                                    session_id: Some(session_id.clone()),
                                    message: message.clone(),
                                },
                            );
                        }
                        let _ = pending.tx.send(Err(message));
                        continue;
                    }
                } else if err.id.as_ref().is_some_and(|v| !v.is_null()) {
                    fail_pending_waiters(&rpc_client, &router, &message);
                    continue;
                }
                router.broadcast_error(message);
            }
        }
    }

    if let Some(rpc_client) = rpc.upgrade() {
        rpc_client.clear_sender();
        router.clear();
        rpc_client.fail_pending_rpcs("agent process closed its output");
    } else {
        router.clear();
    }
}
