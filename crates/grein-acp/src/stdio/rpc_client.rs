use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use tokio::sync::{mpsc, oneshot};

use super::lock;
use super::protocol::{
    DriverEvent, JsonRpcMessage, JsonRpcNotification, JsonRpcRequest, JsonRpcResponse,
    StdioRunnerError, JSONRPC_VERSION,
};

const STDERR_WAIT_TIMEOUT: Duration = Duration::from_millis(350);
const EXIT_HARVEST_WAIT: Duration = Duration::from_millis(50);
const MAX_STDERR_SNIPPET_LINES: usize = 3;
const MAX_STDERR_SNIPPET_CHARS: usize = 300;

/// Transport seam for bidirectional JSON-RPC 2.0 message exchange.
#[async_trait]
pub trait JsonRpcTransport: Send + Sync {
    fn sender(&self) -> Option<mpsc::Sender<JsonRpcMessage>>;

    fn take_incoming(&mut self) -> Option<mpsc::Receiver<JsonRpcMessage>>;

    fn is_running(&self) -> bool;

    fn recent_stderr(&self) -> Vec<String> {
        Vec::new()
    }

    fn exit_status_summary(&self) -> Option<String> {
        None
    }

    async fn wait_for_stderr_briefly(&self, _timeout: Duration) {}

    async fn harvest_exit_status_briefly(&self, _max_wait: Duration) {}

    async fn terminate(&self, timeout_dur: Duration) -> Result<(), StdioRunnerError>;

    fn abort_tasks(&self) {}
}

pub(super) struct PendingRpc {
    pub(super) tx: oneshot::Sender<Result<serde_json::Value, String>>,
    pub(super) persistent_prompt_session: Option<String>,
    pub(super) turn_sink: Option<(String, mpsc::UnboundedSender<DriverEvent>, Arc<AtomicBool>)>,
}

pub(super) type PendingRpcMap = Arc<Mutex<HashMap<u64, PendingRpc>>>;

pub(super) struct RpcClient {
    transport: Arc<dyn JsonRpcTransport>,
    sender: Arc<Mutex<Option<mpsc::Sender<JsonRpcMessage>>>>,
    pending_rpc: PendingRpcMap,
    next_id: AtomicU64,
    shut_down: AtomicBool,
}

impl RpcClient {
    pub(super) fn new(
        transport: Arc<dyn JsonRpcTransport>,
        sender: Arc<Mutex<Option<mpsc::Sender<JsonRpcMessage>>>>,
    ) -> Self {
        Self {
            transport,
            sender,
            pending_rpc: Arc::new(Mutex::new(HashMap::new())),
            next_id: AtomicU64::new(1),
            shut_down: AtomicBool::new(false),
        }
    }

    pub(super) fn transport(&self) -> &dyn JsonRpcTransport {
        &*self.transport
    }

    pub(super) fn sender_handle(&self) -> &Arc<Mutex<Option<mpsc::Sender<JsonRpcMessage>>>> {
        &self.sender
    }

    pub(super) fn mark_shut_down(&self) {
        self.shut_down.store(true, Ordering::SeqCst);
    }

    pub(super) fn is_shut_down(&self) -> bool {
        self.shut_down.load(Ordering::SeqCst)
    }

    pub(super) fn clear_sender(&self) {
        lock(&self.sender).take();
    }

    pub(super) fn fail_pending_rpcs(&self, reason: &str) {
        let entries: Vec<_> = lock(&self.pending_rpc)
            .drain()
            .map(|(_, entry)| entry)
            .collect();
        for entry in entries {
            if let Some((session_id, event_tx, delivered)) = entry.turn_sink {
                if !delivered.swap(true, Ordering::SeqCst) {
                    let _ = event_tx.send(DriverEvent::Error {
                        session_id: Some(session_id),
                        message: reason.to_string(),
                    });
                }
            }
            let _ = entry.tx.send(Err(reason.to_string()));
        }
    }

    #[cfg(test)]
    pub(super) fn pending_count(&self) -> usize {
        lock(&self.pending_rpc).len()
    }

    pub(super) fn take_pending(&self, id: u64) -> Option<PendingRpc> {
        lock(&self.pending_rpc).remove(&id)
    }

    pub(super) fn take_all_pending(&self) -> Vec<PendingRpc> {
        lock(&self.pending_rpc)
            .drain()
            .map(|(_, entry)| entry)
            .collect()
    }

    pub(super) fn remove_pending(&self, id: u64) {
        lock(&self.pending_rpc).remove(&id);
    }

    pub(super) async fn current_sender(
        &self,
    ) -> Result<mpsc::Sender<JsonRpcMessage>, StdioRunnerError> {
        let maybe_sender = lock(&self.sender).clone();
        match maybe_sender {
            Some(sender) => Ok(sender),
            None => Err(self.closed_sender_error().await),
        }
    }

    // Acquire `sender` before `pending_rpc` to match `pump()` cleanup and prevent TOCTOU hangs.
    pub(super) async fn begin_call(
        &self,
        persistent_prompt_session: Option<String>,
        turn_sink: Option<(String, mpsc::UnboundedSender<DriverEvent>, Arc<AtomicBool>)>,
    ) -> Result<
        (
            mpsc::Sender<JsonRpcMessage>,
            u64,
            oneshot::Receiver<Result<serde_json::Value, String>>,
        ),
        StdioRunnerError,
    > {
        let started = {
            let sender_guard = lock(&self.sender);
            sender_guard.as_ref().cloned().map(|sender| {
                let id = self.next_id.fetch_add(1, Ordering::SeqCst);
                let (tx, rx) = oneshot::channel();
                lock(&self.pending_rpc).insert(
                    id,
                    PendingRpc {
                        tx,
                        persistent_prompt_session,
                        turn_sink,
                    },
                );
                (sender, id, rx)
            })
        };
        match started {
            Some(tuple) => Ok(tuple),
            None => Err(self.closed_sender_error().await),
        }
    }

    pub(super) async fn call_with_session(
        &self,
        method: &str,
        params: Option<serde_json::Value>,
        persistent_prompt_session: Option<String>,
    ) -> Result<serde_json::Value, StdioRunnerError> {
        struct RemovePendingOnDrop<'a> {
            client: &'a RpcClient,
            id: u64,
            armed: bool,
        }

        impl Drop for RemovePendingOnDrop<'_> {
            fn drop(&mut self) {
                if self.armed {
                    self.client.remove_pending(self.id);
                }
            }
        }

        let (sender, id, rx) = self.begin_call(persistent_prompt_session, None).await?;
        let mut pending_guard = RemovePendingOnDrop {
            client: self,
            id,
            armed: true,
        };

        let request = JsonRpcMessage::Request(JsonRpcRequest {
            jsonrpc: JSONRPC_VERSION.to_string(),
            id: serde_json::json!(id),
            method: method.to_string(),
            params,
        });

        if sender.send(request).await.is_err() {
            pending_guard.armed = false;
            self.remove_pending(id);
            return Err(self.send_failed_error().await);
        }

        let outcome = rx.await;
        pending_guard.armed = false;
        match outcome {
            Ok(Ok(result)) => Ok(result),
            Ok(Err(message)) => {
                if self.is_shut_down() {
                    Err(StdioRunnerError::ProcessTerminated(message))
                } else if !self.transport.is_running() {
                    Err(self.terminated_error(&message).await)
                } else {
                    Err(StdioRunnerError::CommunicationError(message))
                }
            }
            Err(_) => {
                if self.is_shut_down() {
                    Err(StdioRunnerError::ProcessTerminated(
                        "driver is shut down".into(),
                    ))
                } else {
                    Err(self
                        .terminated_error("agent process closed its output")
                        .await)
                }
            }
        }
    }

    pub(super) async fn call(
        &self,
        method: &str,
        params: Option<serde_json::Value>,
    ) -> Result<serde_json::Value, StdioRunnerError> {
        self.call_with_session(method, params, None).await
    }

    pub(super) async fn send_notification(
        &self,
        method: &str,
        params: Option<serde_json::Value>,
    ) -> Result<(), StdioRunnerError> {
        let sender = self.current_sender().await?;
        let notification = JsonRpcMessage::Notification(JsonRpcNotification {
            jsonrpc: JSONRPC_VERSION.to_string(),
            method: method.to_string(),
            params,
        });
        sender
            .send(notification)
            .await
            .map_err(|_| StdioRunnerError::CommunicationError("agent input channel closed".into()))
    }

    pub(super) async fn send_response(
        &self,
        id: serde_json::Value,
        result: serde_json::Value,
    ) -> Result<(), StdioRunnerError> {
        let sender = self.current_sender().await?;
        let response = JsonRpcMessage::Response(JsonRpcResponse {
            jsonrpc: JSONRPC_VERSION.to_string(),
            id,
            result,
        });
        sender
            .send(response)
            .await
            .map_err(|_| StdioRunnerError::CommunicationError("agent input channel closed".into()))
    }

    pub(super) async fn closed_sender_error(&self) -> StdioRunnerError {
        if self.is_shut_down() {
            return StdioRunnerError::ProcessTerminated("driver is shut down".into());
        }
        self.terminated_error("agent process closed its output")
            .await
    }

    pub(super) async fn send_failed_error(&self) -> StdioRunnerError {
        if self.is_shut_down() {
            return StdioRunnerError::ProcessTerminated("driver is shut down".into());
        }
        self.transport
            .wait_for_stderr_briefly(STDERR_WAIT_TIMEOUT)
            .await;
        if self.transport.is_running() {
            self.transport
                .harvest_exit_status_briefly(EXIT_HARVEST_WAIT)
                .await;
        }
        if !self.transport.is_running() {
            return self.build_terminated_error("agent process closed its output");
        }
        StdioRunnerError::CommunicationError("agent input channel closed".into())
    }

    async fn terminated_error(&self, base: &str) -> StdioRunnerError {
        self.transport
            .wait_for_stderr_briefly(STDERR_WAIT_TIMEOUT)
            .await;
        let _ = self.transport.is_running();
        if self.transport.exit_status_summary().is_none() && !self.is_shut_down() {
            self.transport
                .harvest_exit_status_briefly(EXIT_HARVEST_WAIT)
                .await;
        }
        self.build_terminated_error(base)
    }

    fn build_terminated_error(&self, base: &str) -> StdioRunnerError {
        let exit_status = self.transport.exit_status_summary();
        let stderr_snippet = format_stderr_snippet(self.transport.recent_stderr());
        StdioRunnerError::ProcessTerminated(format_terminated_detail(
            base,
            exit_status.as_deref(),
            stderr_snippet.as_deref(),
        ))
    }
}

pub(super) fn format_stderr_snippet(lines: Vec<String>) -> Option<String> {
    let tail: Vec<&str> = lines
        .iter()
        .map(|line| line.trim())
        .filter(|line| !line.is_empty())
        .rev()
        .take(MAX_STDERR_SNIPPET_LINES)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    if tail.is_empty() {
        return None;
    }
    let joined = tail.join(" | ");
    if joined.chars().count() <= MAX_STDERR_SNIPPET_CHARS {
        return Some(joined);
    }
    let truncated: String = joined.chars().take(MAX_STDERR_SNIPPET_CHARS).collect();
    Some(format!("{truncated}..."))
}

pub(super) fn format_terminated_detail(
    base: &str,
    exit_status: Option<&str>,
    stderr: Option<&str>,
) -> String {
    let mut msg = base.to_string();
    if let Some(status) = exit_status {
        msg.push_str(&format!(" ({status})"));
    }
    if let Some(err) = stderr {
        msg.push_str(": ");
        msg.push_str(err);
    }
    msg
}
