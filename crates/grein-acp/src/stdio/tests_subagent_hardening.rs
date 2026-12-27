use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::json;
use tokio::sync::mpsc;
use tokio::time::timeout;

use super::lock;
use super::parser::{parse_permission_request, translate_session_update};
use super::process::{StdioProcessConfig, StdioProcessRunner, MAX_FRAME_BYTES};
use super::protocol::{
    AgentDriver, DriverEvent, JsonRpcMessage, JsonRpcNotification, JsonRpcRequest, JsonRpcResponse,
    StdioRunnerError, JSONRPC_VERSION,
};
use super::{AcpStdioDriver, JsonRpcTransport};

struct TestTransport {
    outgoing_tx: Mutex<Option<mpsc::Sender<JsonRpcMessage>>>,
    incoming_rx: Mutex<Option<mpsc::Receiver<JsonRpcMessage>>>,
    running: Arc<AtomicBool>,
}

impl TestTransport {
    fn pair() -> (
        Self,
        mpsc::Receiver<JsonRpcMessage>,
        mpsc::Sender<JsonRpcMessage>,
    ) {
        let (out_tx, out_rx) = mpsc::channel(32);
        let (in_tx, in_rx) = mpsc::channel(32);
        (
            Self {
                outgoing_tx: Mutex::new(Some(out_tx)),
                incoming_rx: Mutex::new(Some(in_rx)),
                running: Arc::new(AtomicBool::new(true)),
            },
            out_rx,
            in_tx,
        )
    }
}

#[async_trait]
impl JsonRpcTransport for TestTransport {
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

#[test]
fn stream_and_thought_chunks_extract_parent_tool_use_id() {
    let msg_notif = JsonRpcNotification {
        jsonrpc: JSONRPC_VERSION.into(),
        method: "session/update".into(),
        params: Some(json!({
            "sessionId": "s-parent",
            "update": {
                "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": "child text" },
                "_meta": {
                    "claudeCode": {
                        "parentToolUseId": "  tu-msg-1  "
                    }
                }
            }
        })),
    };
    assert_eq!(
        translate_session_update(&msg_notif),
        Some((
            "s-parent".into(),
            DriverEvent::StreamChunk {
                session_id: "s-parent".into(),
                text: "child text".into(),
                parent_tool_use_id: Some("tu-msg-1".into()),
            }
        ))
    );

    let thought_notif = JsonRpcNotification {
        jsonrpc: JSONRPC_VERSION.into(),
        method: "session/update".into(),
        params: Some(json!({
            "sessionId": "s-parent",
            "_meta": {
                "claudeCode": {
                    "parent_tool_use_id": "tu-thought-2"
                }
            },
            "update": {
                "sessionUpdate": "agent_thought_chunk",
                "content": { "type": "text", "text": "child thought" }
            }
        })),
    };
    assert_eq!(
        translate_session_update(&thought_notif),
        Some((
            "s-parent".into(),
            DriverEvent::ThoughtChunk {
                session_id: "s-parent".into(),
                text: "child thought".into(),
                parent_tool_use_id: Some("tu-thought-2".into()),
            }
        ))
    );

    let blank_meta = JsonRpcNotification {
        jsonrpc: JSONRPC_VERSION.into(),
        method: "session/update".into(),
        params: Some(json!({
            "sessionId": "s-parent",
            "update": {
                "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": "root text" },
                "_meta": { "claudeCode": { "parentToolUseId": "   " } }
            }
        })),
    };
    assert_eq!(
        translate_session_update(&blank_meta),
        Some((
            "s-parent".into(),
            DriverEvent::StreamChunk {
                session_id: "s-parent".into(),
                text: "root text".into(),
                parent_tool_use_id: None,
            }
        ))
    );
}

#[test]
fn snake_case_session_id_accepted_in_updates_and_permissions() {
    let notif = JsonRpcNotification {
        jsonrpc: JSONRPC_VERSION.into(),
        method: "session/update".into(),
        params: Some(json!({
            "session_id": "s-snake-1",
            "update": {
                "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": "hello snake" }
            }
        })),
    };
    assert_eq!(
        translate_session_update(&notif),
        Some((
            "s-snake-1".into(),
            DriverEvent::StreamChunk {
                session_id: "s-snake-1".into(),
                text: "hello snake".into(),
                parent_tool_use_id: None,
            }
        ))
    );

    let req = JsonRpcRequest {
        jsonrpc: JSONRPC_VERSION.into(),
        id: json!("p-snake"),
        method: "session/request_permission".into(),
        params: Some(json!({
            "session_id": "s-snake-perm",
            "toolCall": { "toolCallId": "tc-1", "name": "Bash", "title": "ls" },
            "options": []
        })),
    };
    let (sid, ev) = parse_permission_request(&req).expect("snake_case session_id must parse");
    assert_eq!(sid, "s-snake-perm");
    assert!(matches!(
        ev,
        DriverEvent::PermissionRequested { session_id, .. } if session_id == "s-snake-perm"
    ));
}

#[test]
fn tool_call_update_extracts_broader_raw_and_structured_outputs() {
    let make_update = |update: serde_json::Value| JsonRpcNotification {
        jsonrpc: JSONRPC_VERSION.into(),
        method: "session/update".into(),
        params: Some(json!({ "sessionId": "s1", "update": update })),
    };

    let extract_out = |update: serde_json::Value| -> String {
        match translate_session_update(&make_update(update)) {
            Some((_, DriverEvent::ToolCallUpdate { output, .. })) => output,
            other => panic!("expected ToolCallUpdate, got {other:?}"),
        }
    };

    assert_eq!(
        extract_out(json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "tc-1",
            "status": "completed",
            "rawOutput": "plain raw string"
        })),
        "plain raw string"
    );
    assert_eq!(
        extract_out(json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "tc-2",
            "status": "completed",
            "rawOutput": { "result": "nested result" }
        })),
        "nested result"
    );
    assert_eq!(
        extract_out(json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "tc-3",
            "status": "failed",
            "rawOutput": { "error": { "message": "boom" } }
        })),
        "boom"
    );
    assert_eq!(
        extract_out(json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "tc-4",
            "status": "completed",
            "rawOutput": { "files": ["a.rs"] }
        })),
        "{\"files\":[\"a.rs\"]}"
    );
    assert_eq!(
        extract_out(json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "tc-5",
            "status": "completed",
            "content": { "type": "text", "text": "single content object" }
        })),
        "single content object"
    );
    assert_eq!(
        extract_out(json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "tc-6",
            "status": "completed",
            "result": "top-level result"
        })),
        "top-level result"
    );
    assert_eq!(
        extract_out(json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "tc-7",
            "status": "completed",
            "output": "top-level output"
        })),
        "top-level output"
    );
    assert_eq!(
        extract_out(json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "tc-8",
            "status": "completed",
            "text": "top-level text"
        })),
        "top-level text"
    );
    assert_eq!(
        extract_out(json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "tc-9",
            "status": "failed",
            "error": "top-level error"
        })),
        "top-level error"
    );
    assert_eq!(
        extract_out(json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "tc-10",
            "status": "completed",
            "content": [
                "plain item",
                { "result": "item result" },
                { "output": "item output" },
                { "error": "item error" }
            ]
        })),
        "plain item\nitem result\nitem output\nitem error"
    );
}

#[tokio::test]
async fn unsubscribed_child_permission_routes_to_active_parent_or_cancels() {
    // 1. Orphan permission with zero subscribed sessions gets cancelled immediately.
    let (transport, mut server_rx, server_tx) = TestTransport::pair();
    let driver = AcpStdioDriver::from_transport(transport);

    server_tx
        .send(JsonRpcMessage::Request(JsonRpcRequest {
            jsonrpc: JSONRPC_VERSION.into(),
            id: json!("orphan-perm"),
            method: "session/request_permission".into(),
            params: Some(json!({
                "sessionId": "child-orphan",
                "toolCall": { "toolCallId": "tc-orphan", "name": "Bash", "title": "echo" },
                "options": [{ "optionId": "allow_once", "name": "Allow", "kind": "allow_once" }]
            })),
        }))
        .await
        .expect("send orphan perm");

    let reply = timeout(Duration::from_secs(2), server_rx.recv())
        .await
        .expect("orphan permission must reply promptly instead of buffering")
        .expect("reply message");
    match reply {
        JsonRpcMessage::Response(resp) => {
            assert_eq!(resp.id, json!("orphan-perm"));
            assert_eq!(
                resp.result,
                json!({ "outcome": { "outcome": "cancelled" } })
            );
        }
        other => panic!("expected cancelled Response, got {other:?}"),
    }
    driver.shutdown().await.expect("shutdown");

    // 2. Unsubscribed child sessionId routes to the active parent session even when an idle session exists.
    let (transport2, mut server_rx2, server_tx2) = TestTransport::pair();
    let driver2 = Arc::new(AcpStdioDriver::from_transport(transport2));
    let mut idle_rx = driver2.subscribe_session("sess-idle");
    let mut parent_rx = driver2.subscribe_session("sess-parent");

    let driver_prompt = Arc::clone(&driver2);
    let prompt_task = tokio::spawn(async move {
        driver_prompt
            .submit_prompt("sess-parent", "run child")
            .await
    });

    let prompt_req = timeout(Duration::from_secs(2), server_rx2.recv())
        .await
        .expect("prompt request timeout")
        .expect("prompt request");
    let prompt_id = match prompt_req {
        JsonRpcMessage::Request(r) => r.id,
        other => panic!("expected Request, got {other:?}"),
    };

    server_tx2
        .send(JsonRpcMessage::Request(JsonRpcRequest {
            jsonrpc: JSONRPC_VERSION.into(),
            id: json!("child-perm-1"),
            method: "session/request_permission".into(),
            params: Some(json!({
                "sessionId": "child-subagent-sess",
                "toolCall": { "toolCallId": "tc-child", "name": "Bash", "title": "cargo check" },
                "options": [{ "optionId": "allow_once", "name": "Allow", "kind": "allow_once" }]
            })),
        }))
        .await
        .expect("send child perm");

    let ev = timeout(Duration::from_secs(2), parent_rx.recv())
        .await
        .expect("parent must receive child permission request")
        .expect("parent event");
    match ev {
        DriverEvent::PermissionRequested {
            request_id,
            session_id,
            ..
        } => {
            assert_eq!(request_id, json!("child-perm-1"));
            assert_eq!(session_id, "child-subagent-sess");
            driver2
                .respond_permission(request_id, Some("allow_once"))
                .await
                .expect("respond permission");
        }
        other => panic!("expected PermissionRequested, got {other:?}"),
    }
    assert!(
        idle_rx.try_recv().is_err(),
        "idle session must not receive active parent's child permission"
    );

    let perm_reply = timeout(Duration::from_secs(2), server_rx2.recv())
        .await
        .expect("perm reply timeout")
        .expect("perm reply");
    assert!(matches!(
        perm_reply,
        JsonRpcMessage::Response(ref r) if r.id == json!("child-perm-1")
    ));

    server_tx2
        .send(JsonRpcMessage::Response(JsonRpcResponse {
            jsonrpc: JSONRPC_VERSION.into(),
            id: prompt_id,
            result: json!({ "stopReason": "end_turn" }),
        }))
        .await
        .expect("send prompt response");
    timeout(Duration::from_secs(2), prompt_task)
        .await
        .expect("prompt join")
        .expect("prompt ok")
        .expect("submit_prompt ok");
    driver2.shutdown().await.expect("shutdown 2");

    // 3. Explicit parentSessionId hint routes accurately even when multiple sessions are active.
    let (transport3, _server_rx3, server_tx3) = TestTransport::pair();
    let driver3 = AcpStdioDriver::from_transport(transport3);
    let mut rx_a = driver3.subscribe_session("sess-a");
    let mut rx_b = driver3.subscribe_session("sess-b");

    server_tx3
        .send(JsonRpcMessage::Request(JsonRpcRequest {
            jsonrpc: JSONRPC_VERSION.into(),
            id: json!("hinted-perm"),
            method: "session/request_permission".into(),
            params: Some(json!({
                "sessionId": "child-of-b",
                "parentSessionId": "sess-b",
                "toolCall": { "toolCallId": "tc-b", "name": "Read", "title": "Read file" },
                "options": [{ "optionId": "allow_once", "name": "Allow", "kind": "allow_once" }]
            })),
        }))
        .await
        .expect("send hinted perm");

    let ev_b = timeout(Duration::from_secs(2), rx_b.recv())
        .await
        .expect("sess-b must receive hinted child permission")
        .expect("event b");
    assert!(matches!(
        ev_b,
        DriverEvent::PermissionRequested { request_id, .. } if request_id == json!("hinted-perm")
    ));
    assert!(rx_a.try_recv().is_err());
    driver3.shutdown().await.expect("shutdown 3");
}

#[tokio::test]
async fn non_u64_rpc_response_fails_pending_waiters_without_hanging() {
    let (transport, mut server_rx, server_tx) = TestTransport::pair();
    let driver = Arc::new(AcpStdioDriver::from_transport(transport));

    let driver_clone = Arc::clone(&driver);
    let init_task = tokio::spawn(async move { driver_clone.initialize().await });

    let req = timeout(Duration::from_secs(2), server_rx.recv())
        .await
        .expect("wait init req")
        .expect("init req");
    assert!(matches!(req, JsonRpcMessage::Request(_)));

    server_tx
        .send(JsonRpcMessage::Response(JsonRpcResponse {
            jsonrpc: JSONRPC_VERSION.into(),
            id: json!("1"),
            result: json!({ "protocolVersion": 1 }),
        }))
        .await
        .expect("send string id response");

    let err = timeout(Duration::from_secs(2), init_task)
        .await
        .expect("non-u64 response must fail pending waiter instead of hanging")
        .expect("join")
        .expect_err("non-u64 id must fail initialize");
    assert!(matches!(err, StdioRunnerError::CommunicationError(_)));
    driver.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn oversized_rpc_response_fails_pending_waiter_without_hanging() {
    let script = r#"
while IFS= read -r line; do
    rest=${line#*\"id\":}
    id=${rest%%,*}
    id=${id%%\}*}
    case "$line" in
        *'"method":"initialize"'*)
            printf '{"jsonrpc":"2.0","id":%s,"result":{"blob":"' "$id"
            head -c 17000000 /dev/zero | LC_ALL=C tr '\0' 'x'
            printf '"}}\n'
            ;;
        *'"method":"session/new"'*)
            printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"after-oversize"}}\n' "$id"
            ;;
    esac
done
"#;
    let runner = StdioProcessRunner::spawn(StdioProcessConfig::new("/bin/sh", ["-c", script]))
        .await
        .expect("spawn");
    let driver = AcpStdioDriver::new(runner);

    let err = timeout(Duration::from_secs(15), driver.initialize())
        .await
        .expect("oversized response must not hang initialize()")
        .expect_err("oversized response must fail initialize()");
    assert!(
        err.to_string().contains("oversized")
            || err.to_string().contains(&MAX_FRAME_BYTES.to_string()),
        "unexpected error: {err}"
    );

    let sess = timeout(
        Duration::from_secs(5),
        driver.new_session(std::path::Path::new("/tmp"), None),
    )
    .await
    .expect("subsequent rpc must still work after oversized frame")
    .expect("new_session ok");
    assert_eq!(sess.session_id, "after-oversize");
    driver.shutdown().await.expect("shutdown");

    // Oversized notification must not fail an active initialize() RPC.
    let notif_script = r#"
while IFS= read -r line; do
    rest=${line#*\"id\":}
    id=${rest%%,*}
    id=${id%%\}*}
    case "$line" in
        *'"method":"initialize"'*)
            printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"'
            head -c 17000000 /dev/zero | LC_ALL=C tr '\0' 'n'
            printf '"}}}}\n'
            printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1}}\n' "$id"
            ;;
    esac
done
"#;
    let notif_runner =
        StdioProcessRunner::spawn(StdioProcessConfig::new("/bin/sh", ["-c", notif_script]))
            .await
            .expect("spawn notif script");
    let notif_driver = AcpStdioDriver::new(notif_runner);
    let init = timeout(Duration::from_secs(15), notif_driver.initialize())
        .await
        .expect("initialize must not hang after oversized notification")
        .expect("oversized notification must not fail initialize()");
    assert_eq!(init.protocol_version, 1);
    notif_driver.shutdown().await.expect("shutdown notif");
}

#[cfg(unix)]
#[tokio::test]
async fn child_exit_monitor_unblocks_when_grandchild_inherits_stdout() {
    let pid_file = std::env::temp_dir().join(format!(
        "grein-acp-grandchild-{}-{}.pid",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ));
    let script = format!(
        "sleep 15 & printf '%s\\n' \"$!\" > '{}'; printf '{{\"jsonrpc\":\"2.0\",\"method\":\"session/update\",\"params\":{{\"sessionId\":\"s-gc\",\"update\":{{\"sessionUpdate\":\"agent_message_chunk\",\"content\":{{\"type\":\"text\",\"text\":\"before-exit\"}}}}}}}}\\n'; exit 1",
        pid_file.display()
    );
    let runner = StdioProcessRunner::spawn(StdioProcessConfig::new("/bin/sh", ["-c", &script]))
        .await
        .expect("spawn");
    let driver = AcpStdioDriver::new(runner);
    let mut sub_rx = driver.subscribe_session("s-gc");

    let err = timeout(Duration::from_secs(2), driver.initialize())
        .await
        .expect("initialize must not hang on grandchild keeping stdout open")
        .expect_err("initialize must fail when direct child exits");
    assert!(
        err.to_string().contains("exit status 1"),
        "expected exit status 1 in error, got: {err}"
    );
    assert!(!driver.is_running());

    let ev = timeout(Duration::from_secs(2), sub_rx.recv())
        .await
        .expect("should receive pre-exit chunk")
        .expect("chunk");
    assert!(matches!(
        ev,
        DriverEvent::StreamChunk { ref text, .. } if text == "before-exit"
    ));

    let closed = timeout(Duration::from_secs(2), sub_rx.recv())
        .await
        .expect("subscriber channel must close promptly when direct child exits");
    assert!(closed.is_none());

    if let Ok(pid_str) = std::fs::read_to_string(&pid_file) {
        if let Ok(pid) = pid_str.trim().parse::<i32>() {
            let _ = std::process::Command::new("kill")
                .args(["-9", &pid.to_string()])
                .status();
        }
    }
    let _ = std::fs::remove_file(&pid_file);
}

#[tokio::test]
async fn alias_session_routes_remapped_events_and_cleans_up_on_close() {
    let (transport, mut server_rx, server_tx) = TestTransport::pair();
    let driver = Arc::new(AcpStdioDriver::from_transport(transport));

    let mut rx = driver.subscribe_session("req-sess-1");

    server_tx
        .send(JsonRpcMessage::Notification(JsonRpcNotification {
            jsonrpc: JSONRPC_VERSION.into(),
            method: "session/update".into(),
            params: Some(json!({
                "sessionId": "remap-sess-2",
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": { "type": "text", "text": "early-remap" }
                }
            })),
        }))
        .await
        .expect("send early remap notification");
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(
        rx.try_recv().is_err(),
        "early event on alias must wait until alias_session"
    );

    assert!(AgentDriver::alias_session(driver.as_ref(), "remap-sess-2", "req-sess-1").await);
    let ev1 = timeout(Duration::from_secs(2), rx.recv())
        .await
        .expect("early remap delivered")
        .expect("ev1");
    assert!(matches!(ev1, DriverEvent::StreamChunk { ref text, .. } if text == "early-remap"));

    server_tx
        .send(JsonRpcMessage::Notification(JsonRpcNotification {
            jsonrpc: JSONRPC_VERSION.into(),
            method: "session/update".into(),
            params: Some(json!({
                "sessionId": "remap-sess-2",
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": { "type": "text", "text": "live-remap" }
                }
            })),
        }))
        .await
        .expect("send live remap");
    server_tx
        .send(JsonRpcMessage::Notification(JsonRpcNotification {
            jsonrpc: JSONRPC_VERSION.into(),
            method: "session/update".into(),
            params: Some(json!({
                "sessionId": "req-sess-1",
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": { "type": "text", "text": "live-req" }
                }
            })),
        }))
        .await
        .expect("send live req");

    let ev2 = timeout(Duration::from_secs(2), rx.recv())
        .await
        .expect("ev2")
        .expect("ev2");
    let ev3 = timeout(Duration::from_secs(2), rx.recv())
        .await
        .expect("ev3")
        .expect("ev3");
    assert!(matches!(ev2, DriverEvent::StreamChunk { ref text, .. } if text == "live-remap"));
    assert!(matches!(ev3, DriverEvent::StreamChunk { ref text, .. } if text == "live-req"));

    let driver_for_prompt = Arc::clone(&driver);
    let prompt_task =
        tokio::spawn(async move { driver_for_prompt.submit_prompt("remap-sess-2", "hi").await });
    let prompt_req = timeout(Duration::from_secs(2), server_rx.recv())
        .await
        .expect("prompt req")
        .expect("req");
    let prompt_id = match prompt_req {
        JsonRpcMessage::Request(req) => req.id,
        other => panic!("expected Request, got {other:?}"),
    };
    server_tx
        .send(JsonRpcMessage::Response(JsonRpcResponse {
            jsonrpc: JSONRPC_VERSION.into(),
            id: prompt_id,
            result: json!({ "stopReason": "end_turn" }),
        }))
        .await
        .expect("send prompt response");
    timeout(Duration::from_secs(2), prompt_task)
        .await
        .expect("prompt join")
        .expect("join ok")
        .expect("prompt ok");

    let completed = timeout(Duration::from_secs(2), rx.recv())
        .await
        .expect("PromptCompleted")
        .expect("ev");
    assert!(matches!(
        completed,
        DriverEvent::PromptCompleted { ref session_id, .. } if session_id == "remap-sess-2"
    ));

    let driver_for_close = Arc::clone(&driver);
    let close_task =
        tokio::spawn(async move { driver_for_close.close_session("remap-sess-2").await });
    let close_req = timeout(Duration::from_secs(2), server_rx.recv())
        .await
        .expect("close req")
        .expect("req");
    let close_id = match close_req {
        JsonRpcMessage::Request(req) => req.id,
        other => panic!("expected Request, got {other:?}"),
    };
    server_tx
        .send(JsonRpcMessage::Response(JsonRpcResponse {
            jsonrpc: JSONRPC_VERSION.into(),
            id: close_id,
            result: json!({}),
        }))
        .await
        .expect("send close response");
    timeout(Duration::from_secs(2), close_task)
        .await
        .expect("close join")
        .expect("join ok")
        .expect("close ok");

    let closed = timeout(Duration::from_secs(2), rx.recv())
        .await
        .expect("closed");
    assert!(
        closed.is_none(),
        "close_session on alias must remove canonical sink"
    );

    driver.shutdown().await.expect("shutdown");
}
