use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::json;
use tokio::sync::mpsc;

use crate::driver::{AgentLifecycle, PromptExecutor, SessionConfigurator, SessionStore};

use super::lock;
use super::protocol::{
    AgentDriver, DriverEvent, JsonRpcMessage, JsonRpcNotification, JsonRpcResponse,
    StdioRunnerError, JSONRPC_VERSION,
};
use super::{AcpStdioDriver, JsonRpcTransport};

struct InMemoryJsonRpcTransport {
    outgoing_tx: Mutex<Option<mpsc::Sender<JsonRpcMessage>>>,
    incoming_rx: Mutex<Option<mpsc::Receiver<JsonRpcMessage>>>,
    running: Arc<AtomicBool>,
}

impl InMemoryJsonRpcTransport {
    fn channel_pair() -> (
        Self,
        mpsc::Receiver<JsonRpcMessage>,
        mpsc::Sender<JsonRpcMessage>,
    ) {
        let (out_tx, out_rx) = mpsc::channel(32);
        let (in_tx, in_rx) = mpsc::channel(32);
        let transport = Self {
            outgoing_tx: Mutex::new(Some(out_tx)),
            incoming_rx: Mutex::new(Some(in_rx)),
            running: Arc::new(AtomicBool::new(true)),
        };
        (transport, out_rx, in_tx)
    }
}

#[async_trait]
impl JsonRpcTransport for InMemoryJsonRpcTransport {
    fn sender(&self) -> Option<mpsc::Sender<JsonRpcMessage>> {
        lock(&self.outgoing_tx).clone()
    }

    fn take_incoming(&mut self) -> Option<mpsc::Receiver<JsonRpcMessage>> {
        lock(&self.incoming_rx).take()
    }

    fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    async fn terminate(&self, _timeout_dur: Duration) -> Result<(), StdioRunnerError> {
        self.running.store(false, Ordering::SeqCst);
        lock(&self.outgoing_tx).take();
        Ok(())
    }
}

#[tokio::test]
async fn acp_stdio_driver_works_over_in_memory_json_rpc_transport() {
    let (transport, mut server_rx, server_tx) = InMemoryJsonRpcTransport::channel_pair();
    let driver = Arc::new(AcpStdioDriver::from_transport(transport));

    let server_task = tokio::spawn(async move {
        while let Some(msg) = server_rx.recv().await {
            if let JsonRpcMessage::Request(req) = msg {
                match req.method.as_str() {
                    "initialize" => {
                        let _ = server_tx
                            .send(JsonRpcMessage::Response(JsonRpcResponse {
                                jsonrpc: JSONRPC_VERSION.into(),
                                id: req.id,
                                result: json!({
                                    "protocolVersion": 1,
                                    "agentInfo": { "name": "mem-agent", "version": "0.1" },
                                }),
                            }))
                            .await;
                    }
                    "session/new" => {
                        let _ = server_tx
                            .send(JsonRpcMessage::Response(JsonRpcResponse {
                                jsonrpc: JSONRPC_VERSION.into(),
                                id: req.id,
                                result: json!({ "sessionId": "mem-sess-1" }),
                            }))
                            .await;
                    }
                    "session/prompt" => {
                        let _ = server_tx
                            .send(JsonRpcMessage::Notification(JsonRpcNotification {
                                jsonrpc: JSONRPC_VERSION.into(),
                                method: "session/update".into(),
                                params: Some(json!({
                                    "sessionId": "mem-sess-1",
                                    "update": {
                                        "sessionUpdate": "agent_message_chunk",
                                        "content": { "text": "hello from memory" }
                                    }
                                })),
                            }))
                            .await;
                        let _ = server_tx
                            .send(JsonRpcMessage::Response(JsonRpcResponse {
                                jsonrpc: JSONRPC_VERSION.into(),
                                id: req.id,
                                result: json!({ "stopReason": "end_turn" }),
                            }))
                            .await;
                    }
                    "session/set_model" => {
                        let _ = server_tx
                            .send(JsonRpcMessage::Response(JsonRpcResponse {
                                jsonrpc: JSONRPC_VERSION.into(),
                                id: req.id,
                                result: json!({}),
                            }))
                            .await;
                    }
                    _ => {}
                }
            }
        }
    });

    fn assert_segregated_ports<T>(_: &T)
    where
        T: AgentLifecycle + SessionStore + PromptExecutor + SessionConfigurator + ?Sized,
    {
    }

    let dyn_driver: Arc<dyn AgentDriver> = driver.clone();
    assert_segregated_ports(&*dyn_driver);

    let lifecycle: &dyn AgentLifecycle = driver.as_ref();
    let sessions: &dyn SessionStore = driver.as_ref();
    let executor: &dyn PromptExecutor = driver.as_ref();
    let configurator: &dyn SessionConfigurator = driver.as_ref();

    assert!(lifecycle.is_running());
    let init = lifecycle.initialize().await.expect("initialize");
    assert_eq!(init.agent_name.as_deref(), Some("mem-agent"));

    let session = sessions
        .new_session(Path::new("/tmp"), None)
        .await
        .expect("new_session");
    assert_eq!(session.session_id, "mem-sess-1");

    configurator
        .set_session_model(&session.session_id, "test-model")
        .await
        .expect("set_session_model");

    let mut rx = executor
        .send_prompt(&session.session_id, "hi")
        .await
        .expect("send_prompt");

    let chunk = rx.recv().await.expect("stream chunk");
    assert_eq!(
        chunk,
        DriverEvent::StreamChunk {
            session_id: "mem-sess-1".into(),
            text: "hello from memory".into(),
            parent_tool_use_id: None,
        }
    );
    let done = rx.recv().await.expect("prompt completed");
    assert_eq!(
        done,
        DriverEvent::PromptCompleted {
            session_id: "mem-sess-1".into(),
            stop_reason: "end_turn".into(),
            usage: None,
        }
    );

    lifecycle.shutdown().await.expect("shutdown");
    assert!(!lifecycle.is_running());
    let _ = server_task.await;
}

#[tokio::test]
async fn unsupported_server_request_replies_with_jsonrpc_method_not_found() {
    use super::protocol::JsonRpcRequest;
    use tokio::time::timeout;

    let (transport, mut server_rx, server_tx) = InMemoryJsonRpcTransport::channel_pair();
    let driver = AcpStdioDriver::from_transport(transport);

    server_tx
        .send(JsonRpcMessage::Request(JsonRpcRequest {
            jsonrpc: JSONRPC_VERSION.into(),
            id: json!(77),
            method: "fs/read_text_file".into(),
            params: Some(json!({ "path": "/etc/passwd" })),
        }))
        .await
        .expect("send server request");

    let reply = timeout(Duration::from_secs(2), server_rx.recv())
        .await
        .expect("timed out waiting for JSON-RPC error reply (would deadlock server)")
        .expect("expected error reply");
    match reply {
        JsonRpcMessage::Error(err) => {
            assert_eq!(err.id, Some(json!(77)));
            assert_eq!(err.error.get("code"), Some(&json!(-32601)));
            assert_eq!(err.error.get("message"), Some(&json!("Method not found")));
        }
        other => panic!("expected JsonRpcMessage::Error(-32601), got {other:?}"),
    }

    driver.shutdown().await.expect("shutdown");
}
