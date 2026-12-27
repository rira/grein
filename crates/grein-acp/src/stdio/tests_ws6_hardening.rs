use std::path::Path;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::json;
use tokio::io::AsyncRead;
use tokio::sync::mpsc;
use tokio::time::timeout;
use tokio_util::bytes::BytesMut;
use tokio_util::codec::Decoder;

use super::codec::{LossyBoundedLineCodec, LossyLineReader, ReadLineEvent, MAX_FRAME_BYTES};
use super::lock;
use super::parser::{
    invalid_version_response_to_error, oversized_frame_to_error, undecodable_response_to_error,
};
use super::process::{StdioProcessConfig, StdioProcessRunner};
use super::protocol::{
    DriverEvent, JsonRpcMessage, JsonRpcNotification, JsonRpcRequest, JsonRpcResponse,
    StdioRunnerError, JSONRPC_VERSION,
};
use super::session_router::SessionRouter;
use super::{AcpStdioDriver, JsonRpcTransport};

struct BoundedTestTransport {
    outgoing_tx: Mutex<Option<mpsc::Sender<JsonRpcMessage>>>,
    incoming_rx: Mutex<Option<mpsc::Receiver<JsonRpcMessage>>>,
    running: Arc<AtomicBool>,
}

impl BoundedTestTransport {
    fn pair(
        out_cap: usize,
        in_cap: usize,
    ) -> (
        Self,
        mpsc::Receiver<JsonRpcMessage>,
        mpsc::Sender<JsonRpcMessage>,
    ) {
        let (out_tx, out_rx) = mpsc::channel(out_cap);
        let (in_tx, in_rx) = mpsc::channel(in_cap);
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
impl JsonRpcTransport for BoundedTestTransport {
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

struct ChunkedReader {
    chunks: std::collections::VecDeque<Vec<u8>>,
}

impl AsyncRead for ChunkedReader {
    fn poll_read(
        mut self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let Some(front) = self.chunks.front_mut() else {
            return Poll::Ready(Ok(()));
        };
        let to_copy = front.len().min(buf.remaining());
        buf.put_slice(&front[..to_copy]);
        front.drain(..to_copy);
        if front.is_empty() {
            self.chunks.pop_front();
        }
        Poll::Ready(Ok(()))
    }
}

#[test]
fn rolling_tail_emits_only_at_newline_or_eof_and_preserves_tail_id() {
    let mut codec = LossyBoundedLineCodec::new();
    let mut buf = BytesMut::new();

    buf.extend_from_slice(br#"{"jsonrpc":"2.0","result":{"blob":""#);
    buf.resize(MAX_FRAME_BYTES + 128, b'a');
    assert_eq!(codec.decode(&mut buf).expect("decode first chunk"), None);
    assert!(
        codec.take_oversized_event().is_none(),
        "oversized event must NOT emit before newline or EOF"
    );

    buf.extend_from_slice(br#""},"id":42}"#);
    buf.extend_from_slice(b"\n");
    buf.extend_from_slice(b"{\"jsonrpc\":\"2.0\",\"method\":\"after\"}\n");

    let next_line = codec.decode(&mut buf).expect("decode tail + next");
    assert_eq!(
        next_line.as_deref(),
        Some(r#"{"jsonrpc":"2.0","method":"after"}"#)
    );
    let (head, tail) = codec
        .take_oversized_event()
        .expect("oversized event emitted at newline");
    let err_msg = oversized_frame_to_error(&head, &tail, MAX_FRAME_BYTES)
        .expect("oversized response must produce error message");
    match err_msg {
        JsonRpcMessage::Error(err) => {
            assert_eq!(err.id, Some(json!(42)));
        }
        other => panic!("expected JsonRpcMessage::Error, got {other:?}"),
    }

    // Also verify EOF without newline emits with rolling tail intact.
    let mut eof_buf = BytesMut::new();
    eof_buf.extend_from_slice(br#"{"jsonrpc":"2.0","result":{"blob":""#);
    eof_buf.resize(MAX_FRAME_BYTES + 32, b'z');
    assert_eq!(
        codec.decode(&mut eof_buf).expect("decode eof chunk 1"),
        None
    );
    assert!(codec.take_oversized_event().is_none());

    eof_buf.extend_from_slice(br#""},"id":99}"#);
    assert_eq!(codec.decode_eof(&mut eof_buf).expect("decode_eof"), None);
    let (head, tail) = codec
        .take_oversized_event()
        .expect("oversized event emitted at EOF");
    match oversized_frame_to_error(&head, &tail, MAX_FRAME_BYTES) {
        Some(JsonRpcMessage::Error(err)) => assert_eq!(err.id, Some(json!(99))),
        other => panic!("expected Error with id 99, got {other:?}"),
    }
}

#[tokio::test]
async fn lossy_line_reader_emits_oversized_event_before_following_line() {
    let mut chunk1 = br#"{"jsonrpc":"2.0","result":{"blob":""#.to_vec();
    chunk1.resize(MAX_FRAME_BYTES + 64, b'x');
    let chunk2 = br#""},"id":7}
{"jsonrpc":"2.0","method":"ok"}
"#
    .to_vec();

    let mut reader = LossyLineReader::new(ChunkedReader {
        chunks: [chunk1, chunk2].into_iter().collect(),
    });

    match reader.next_event().await.expect("first event") {
        ReadLineEvent::OversizedFrame { head, tail } => {
            let err = oversized_frame_to_error(&head, &tail, MAX_FRAME_BYTES).expect("err msg");
            assert!(matches!(err, JsonRpcMessage::Error(ref e) if e.id == Some(json!(7))));
        }
        ReadLineEvent::Line(line) => panic!("expected OversizedFrame first, got Line({line})"),
    }

    match reader.next_event().await.expect("second event") {
        ReadLineEvent::Line(line) => assert_eq!(line, r#"{"jsonrpc":"2.0","method":"ok"}"#),
        ReadLineEvent::OversizedFrame { .. } => panic!("unexpected second OversizedFrame"),
    }
}

#[tokio::test]
async fn oversized_frame_with_tail_id_fails_only_matching_rpc() {
    let (transport, mut server_rx, server_tx) = BoundedTestTransport::pair(8, 8);
    let driver = Arc::new(AcpStdioDriver::from_transport(transport));

    let d1 = Arc::clone(&driver);
    let init_task = tokio::spawn(async move { d1.initialize().await });
    let d2 = Arc::clone(&driver);
    let new_task = tokio::spawn(async move { d2.new_session(Path::new("/tmp"), None).await });

    let req1 = timeout(Duration::from_secs(2), server_rx.recv())
        .await
        .expect("req1 timeout")
        .expect("req1");
    let req2 = timeout(Duration::from_secs(2), server_rx.recv())
        .await
        .expect("req2 timeout")
        .expect("req2");
    let (id1, method1) = match req1 {
        JsonRpcMessage::Request(r) => (r.id.as_u64().expect("u64 id1"), r.method),
        other => panic!("expected Request, got {other:?}"),
    };
    let (id2, _method2) = match req2 {
        JsonRpcMessage::Request(r) => (r.id.as_u64().expect("u64 id2"), r.method),
        other => panic!("expected Request, got {other:?}"),
    };

    let head = r#"{"jsonrpc":"2.0","result":{"blob":"xxxx"#.to_string();
    let tail = format!(r#"xxxx"}},"id":{id1}}}"#);
    let err_msg = oversized_frame_to_error(&head, &tail, MAX_FRAME_BYTES).expect("err msg");
    server_tx.send(err_msg).await.expect("send oversized error");
    server_tx
        .send(JsonRpcMessage::Response(JsonRpcResponse {
            jsonrpc: JSONRPC_VERSION.into(),
            id: json!(id2),
            result: json!({ "sessionId": "surviving-session", "protocolVersion": 1 }),
        }))
        .await
        .expect("send valid response");

    let init_res = timeout(Duration::from_secs(2), init_task)
        .await
        .expect("init timeout")
        .expect("init join");
    let new_res = timeout(Duration::from_secs(2), new_task)
        .await
        .expect("new timeout")
        .expect("new join");

    if method1 == "initialize" {
        assert!(init_res.is_err(), "matching oversized RPC must fail");
        assert_eq!(
            new_res.expect("concurrent RPC must succeed").session_id,
            "surviving-session"
        );
    } else {
        assert!(new_res.is_err(), "matching oversized RPC must fail");
        assert_eq!(
            init_res
                .expect("concurrent RPC must succeed")
                .protocol_version,
            1
        );
    }

    driver.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn pump_does_not_deadlock_when_stdin_is_full_on_fallback_replies() {
    let (transport, _server_rx, server_tx) = BoundedTestTransport::pair(1, 8);
    let fill_sender = transport.sender().expect("sender");
    fill_sender
        .try_send(JsonRpcMessage::Notification(JsonRpcNotification {
            jsonrpc: JSONRPC_VERSION.into(),
            method: "filler".into(),
            params: None,
        }))
        .expect("fill stdin channel to capacity 1");

    let driver = AcpStdioDriver::from_transport(transport);
    let mut sub_rx = driver.subscribe_session("s-live");
    // Second subscriber makes an unknown sessionId permission ambiguous/unrouted so it hits fallback cancel.
    let _sub_rx_other = driver.subscribe_session("s-other");

    // Both fallback replies hit TrySendError::Full and must be offloaded.
    server_tx
        .send(JsonRpcMessage::Request(JsonRpcRequest {
            jsonrpc: JSONRPC_VERSION.into(),
            id: json!(101),
            method: "fs/read_text_file".into(),
            params: Some(json!({})),
        }))
        .await
        .expect("send unsupported req");
    server_tx
        .send(JsonRpcMessage::Request(JsonRpcRequest {
            jsonrpc: JSONRPC_VERSION.into(),
            id: json!(102),
            method: "session/request_permission".into(),
            params: Some(json!({
                "sessionId": "orphan-child",
                "toolCall": { "toolCallId": "tc-1", "name": "Bash", "title": "ls" },
                "options": []
            })),
        }))
        .await
        .expect("send orphan perm");
    server_tx
        .send(JsonRpcMessage::Notification(JsonRpcNotification {
            jsonrpc: JSONRPC_VERSION.into(),
            method: "session/update".into(),
            params: Some(json!({
                "sessionId": "s-live",
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": { "type": "text", "text": "still-flowing" }
                }
            })),
        }))
        .await
        .expect("send notification");

    let ev = timeout(Duration::from_secs(2), sub_rx.recv())
        .await
        .expect("pump must not deadlock on full stdin")
        .expect("live event");
    assert_eq!(
        ev,
        DriverEvent::StreamChunk {
            session_id: "s-live".into(),
            text: "still-flowing".into(),
            parent_tool_use_id: None,
        }
    );
    assert!(
        driver.background_task_count() >= 1,
        "fallback reply tasks must be tracked for deterministic shutdown abort"
    );

    driver.shutdown().await.expect("shutdown");
    assert_eq!(driver.background_task_count(), 0);
}

#[tokio::test]
async fn cancellation_guards_clean_up_load_session_rpc_and_send_prompt() {
    let (transport, mut server_rx, _server_tx) = BoundedTestTransport::pair(1, 8);
    let fill_sender = transport.sender().expect("sender");
    let driver = AcpStdioDriver::from_transport(transport);

    let load_res = timeout(
        Duration::from_millis(30),
        driver.load_session("cancel-load", Path::new("/tmp"), &[]),
    )
    .await;
    assert!(
        load_res.is_err(),
        "load_session should time out awaiting reply"
    );
    assert_eq!(
        driver.temp_load_count(),
        0,
        "temp load sink must be cleaned on drop"
    );
    assert_eq!(
        driver.pending_rpc_count(),
        0,
        "pending rpc must be removed on drop"
    );
    assert!(!driver.has_persistent_sink("cancel-load"));

    while server_rx.try_recv().is_ok() {}
    let init_res = timeout(Duration::from_millis(30), driver.initialize()).await;
    assert!(
        init_res.is_err(),
        "initialize should time out awaiting reply"
    );
    assert_eq!(
        driver.pending_rpc_count(),
        0,
        "pending rpc must be removed on cancel"
    );

    while server_rx.try_recv().is_ok() {}
    // Fill stdin so send_prompt blocks inside sender.send(...).await and gets cancelled.
    fill_sender
        .try_send(JsonRpcMessage::Notification(JsonRpcNotification {
            jsonrpc: JSONRPC_VERSION.into(),
            method: "blocker".into(),
            params: None,
        }))
        .expect("fill stdin");
    let sp_res = timeout(
        Duration::from_millis(30),
        driver.send_prompt("cancel-prompt", "hi"),
    )
    .await;
    assert!(sp_res.is_err(), "send_prompt should time out on full stdin");
    assert_eq!(
        driver.pending_rpc_count(),
        0,
        "send_prompt guard must clean pending rpc"
    );
    assert!(
        !driver.has_prompt_sink("cancel-prompt"),
        "send_prompt guard must remove prompt sink"
    );

    driver.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn send_prompt_tracks_waiter_and_delivers_single_error_on_shutdown() {
    let (transport, _server_rx, _server_tx) = BoundedTestTransport::pair(8, 8);
    let driver = AcpStdioDriver::from_transport(transport);

    let mut rx = driver
        .send_prompt("tracked-sess", "hello")
        .await
        .expect("send_prompt");
    assert_eq!(driver.background_task_count(), 1);

    driver.shutdown().await.expect("shutdown");
    assert_eq!(driver.background_task_count(), 0);

    let first = timeout(Duration::from_secs(2), rx.recv())
        .await
        .expect("first timeout")
        .expect("expected single terminal error");
    assert!(
        matches!(first, DriverEvent::Error { session_id: Some(ref sid), .. } if sid == "tracked-sess")
    );

    let second = timeout(Duration::from_secs(2), rx.recv())
        .await
        .expect("channel must close after terminal error");
    assert!(second.is_none());
}

#[test]
fn undecodable_and_invalid_version_response_helpers_preserve_exact_id() {
    assert!(undecodable_response_to_error("not json", "syntax").is_none());
    assert!(undecodable_response_to_error(r#"{"id":1,"method":"ping"}"#, "missing").is_none());
    assert!(undecodable_response_to_error(r#"{"id":null,"result":{}}"#, "null id").is_none());

    match undecodable_response_to_error(
        r#"{"jsonrpc":"2.0","id":7,"result":{},"error":{"code":-1,"message":"both"}}"#,
        "conflict",
    ) {
        Some(JsonRpcMessage::Error(err)) => {
            assert_eq!(err.id, Some(json!(7)));
            assert_eq!(err.error.get("code"), Some(&json!(-32700)));
        }
        other => panic!("expected protocol error for id 7, got {other:?}"),
    }

    match undecodable_response_to_error(r#"{"id":"req-str","result":{"ok":true}}"#, "no version") {
        Some(JsonRpcMessage::Error(err)) => assert_eq!(err.id, Some(json!("req-str"))),
        other => panic!("expected protocol error for string id, got {other:?}"),
    }

    let bad_ver = JsonRpcMessage::Response(JsonRpcResponse {
        jsonrpc: "1.0".into(),
        id: json!(11),
        result: json!({}),
    });
    match invalid_version_response_to_error(&bad_ver) {
        Some(JsonRpcMessage::Error(err)) => assert_eq!(err.id, Some(json!(11))),
        other => panic!("expected version error for id 11, got {other:?}"),
    }

    let bad_notif = JsonRpcMessage::Notification(JsonRpcNotification {
        jsonrpc: "1.0".into(),
        method: "legacy".into(),
        params: None,
    });
    assert!(invalid_version_response_to_error(&bad_notif).is_none());
}

#[cfg(unix)]
#[tokio::test]
async fn stdio_process_runner_fails_fast_on_undecodable_response_frame() {
    let script = r#"
while IFS= read -r line; do
    rest=${line#*\"id\":}
    id=${rest%%,*}
    id=${id%%\}*}
    case "$line" in
        *'"method":"initialize"'*)
            printf '{"jsonrpc":"2.0","id":%s,"result":{},"error":{"code":-1,"message":"conflict"}}\n' "$id"
            ;;
        *'"method":"session/new"'*)
            printf '{"id":%s,"result":{"sessionId":"bad-no-ver"}}\n' "$id"
            ;;
        *'"method":"session/list"'*)
            printf '{"jsonrpc":"1.0","id":%s,"result":{"sessions":[]}}\n' "$id"
            ;;
    esac
done
"#;
    let runner = StdioProcessRunner::spawn(StdioProcessConfig::new("/bin/sh", ["-c", script]))
        .await
        .expect("spawn");
    let driver = AcpStdioDriver::new(runner);

    let init_err = timeout(Duration::from_secs(2), driver.initialize())
        .await
        .expect("undecodable response must not hang initialize")
        .expect_err("must fail fast");
    assert!(init_err
        .to_string()
        .contains("undecodable JSON-RPC response frame"));

    let new_err = timeout(
        Duration::from_secs(2),
        driver.new_session(Path::new("/tmp"), None),
    )
    .await
    .expect("missing version response must not hang new_session")
    .expect_err("must fail fast");
    assert!(new_err
        .to_string()
        .contains("undecodable JSON-RPC response frame"));

    let list_err = timeout(Duration::from_secs(2), driver.list_sessions(None))
        .await
        .expect("bad version response must not hang list_sessions")
        .expect_err("must fail fast");
    assert!(list_err
        .to_string()
        .contains("unsupported JSON-RPC version"));

    driver.shutdown().await.expect("shutdown");
}

#[cfg(unix)]
#[tokio::test]
async fn subprocess_runner_caps_oversized_stdout_and_returns_not_running_before_stdin_write() {
    use crate::runner::{
        JsonRpcRequest as RunnerReq, RunnerError, SubprocessConfig, SubprocessRunner,
    };

    let script = r#"
head -c 17000000 /dev/zero | LC_ALL=C tr '\0' 'a'
printf '\n'
IFS= read -r line
printf '%s\n' "$line"
"#;
    let mut runner = SubprocessRunner::spawn(SubprocessConfig::new(
        "/bin/sh",
        vec!["-c".to_string(), script.to_string()],
    ))
    .await
    .expect("spawn bounded subprocess");

    let rx = runner
        .send_request(RunnerReq::new("ok-after-big", "ping", json!({})))
        .await
        .expect("send_request");
    let resp = timeout(Duration::from_secs(15), rx)
        .await
        .expect("valid line after oversized stdout must resolve")
        .expect("oneshot ok");
    assert_eq!(resp.id, "ok-after-big");
    runner.shutdown().await.expect("shutdown");

    struct TempFileGuard(std::path::PathBuf);
    impl Drop for TempFileGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    let capture = TempFileGuard(std::env::temp_dir().join(format!(
        "grein-ws6-closed-stdout-{}-{}.log",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    )));
    let _ = std::fs::remove_file(&capture.0);
    let closed_script = format!("exec 1>&-; cat > '{}'", capture.0.display());
    let mut closed_runner = SubprocessRunner::spawn(SubprocessConfig::new(
        "/bin/sh",
        vec!["-c".to_string(), closed_script],
    ))
    .await
    .expect("spawn closed stdout");

    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while !closed_runner.is_stdout_closed() && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(
        closed_runner.is_stdout_closed(),
        "stdout_task did not observe EOF in time"
    );

    let err = closed_runner
        .send_request(RunnerReq::new("must-not-write", "ping", json!({})))
        .await
        .expect_err("closed stdout must fail immediately with NotRunning");
    assert!(
        matches!(err, RunnerError::NotRunning),
        "expected RunnerError::NotRunning, got {err:?}"
    );
    closed_runner.shutdown().await.expect("shutdown closed");

    let written = std::fs::read_to_string(&capture.0).unwrap_or_default();
    assert!(
        written.is_empty(),
        "send_request must return NotRunning BEFORE writing to stdin, got: {written}"
    );
}

#[test]
fn router_preserves_early_prompt_completed_and_avoids_temp_load_permission_swallow() {
    let router = SessionRouter::new();
    let (sender_tx, _sender_rx) = mpsc::channel(1);
    let sender_lock = Mutex::new(Some(sender_tx));

    // PromptCompleted dispatched to a dropped persistent subscriber is re-buffered.
    let sub1 = router.subscribe_session("s-rejoin", &sender_lock);
    drop(sub1);
    router.dispatch_to_persistent(
        "s-rejoin",
        DriverEvent::PromptCompleted {
            session_id: "s-rejoin".into(),
            stop_reason: "end_turn".into(),
            usage: None,
        },
    );
    let mut sub2 = router.subscribe_session("s-rejoin", &sender_lock);
    assert!(matches!(
        sub2.try_recv().ok(),
        Some(DriverEvent::PromptCompleted { ref session_id, .. }) if session_id == "s-rejoin"
    ));

    // PromptCompleted during an active temp_load survives discard_temp_load_sink.
    let token = router
        .register_temp_load_sink("s-load")
        .expect("temp token");
    router.dispatch(
        "s-load",
        DriverEvent::StreamChunk {
            session_id: "s-load".into(),
            text: "stale".into(),
            parent_tool_use_id: None,
        },
    );
    router.dispatch_to_persistent(
        "s-load",
        DriverEvent::PromptCompleted {
            session_id: "s-load".into(),
            stop_reason: "end_turn".into(),
            usage: None,
        },
    );
    // Permission request must NOT be swallowed by temp_loads.
    let perm = DriverEvent::PermissionRequested {
        request_id: json!(5),
        session_id: "s-load".into(),
        tool_call_id: "tc".into(),
        tool_name: "Bash".into(),
        title: "ls".into(),
        args: json!({}),
        kind: None,
        claude_tool_name: None,
        options: vec![],
    };
    let perm_res = router.dispatch_permission("s-load", None, perm);
    assert!(
        perm_res.is_ok(),
        "permission should route to live s-rejoin rather than temp load"
    );
    assert!(matches!(
        sub2.try_recv().ok(),
        Some(DriverEvent::PermissionRequested { request_id, .. }) if request_id == json!(5)
    ));

    router.discard_temp_load_sink("s-load", Some(token));
    let mut load_rx = router.subscribe_session("s-load", &sender_lock);
    assert!(matches!(
        load_rx.try_recv().ok(),
        Some(DriverEvent::PromptCompleted { ref session_id, .. }) if session_id == "s-load"
    ));
    assert!(
        load_rx.try_recv().is_err(),
        "stale chunk from discarded load must not appear"
    );

    // Active unsubscribed session must NOT misroute its own permission to an unrelated idle session.
    let router2 = SessionRouter::new();
    let mut idle_rx = router2.subscribe_session("s-idle", &sender_lock);
    let _active_guard = router2.enter_active_prompt("s-active-no-sink");
    let own_perm = DriverEvent::PermissionRequested {
        request_id: json!(9),
        session_id: "s-active-no-sink".into(),
        tool_call_id: "tc".into(),
        tool_name: "Bash".into(),
        title: "ls".into(),
        args: json!({}),
        kind: None,
        claude_tool_name: None,
        options: vec![],
    };
    assert!(router2
        .dispatch_permission("s-active-no-sink", None, own_perm)
        .is_err());
    assert!(idle_rx.try_recv().is_err());
}

#[test]
fn router_finish_temp_load_preserves_order_and_protects_prompt_completed_from_eviction() {
    let router = SessionRouter::new();
    let (sender_tx, _sender_rx) = mpsc::channel(1);
    let sender_lock = Mutex::new(Some(sender_tx));

    let token = router
        .register_temp_load_sink("s-order")
        .expect("temp token");
    for i in 0..70 {
        router.dispatch(
            "s-order",
            DriverEvent::StreamChunk {
                session_id: "s-order".into(),
                text: format!("c{i}"),
                parent_tool_use_id: None,
            },
        );
    }
    router.dispatch_to_persistent(
        "s-order",
        DriverEvent::PromptCompleted {
            session_id: "s-order".into(),
            stop_reason: "end_turn".into(),
            usage: None,
        },
    );
    router.finish_temp_load_sink("s-order", Some(token));

    let mut rx = router.subscribe_session("s-order", &sender_lock);
    let mut events = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        events.push(ev);
    }
    assert_eq!(
        events.len(),
        64,
        "early_events buffer should be capped at 64"
    );
    assert!(
        matches!(
            events.get(62),
            Some(DriverEvent::StreamChunk { ref text, .. }) if text == "c69"
        ),
        "latest replay chunk must precede PromptCompleted: {:?}",
        events.get(62)
    );
    assert!(
        matches!(events.last(), Some(DriverEvent::PromptCompleted { .. })),
        "PromptCompleted must survive >=64 replay chunks and remain last"
    );
}

#[test]
fn undecodable_response_ignores_malformed_request_with_method_key() {
    let raw = r#"{"jsonrpc":"2.0","id":7,"method":"fs/read_text_file","result":{}}"#;
    assert!(super::parser::undecodable_response_to_error(raw, "bad").is_none());
}

#[test]
fn router_send_or_prune_buffers_event_when_concurrent_resubscribe_races() {
    let router = SessionRouter::new();
    let (sender_tx, _sender_rx) = mpsc::channel(1);
    let sender_lock = Mutex::new(Some(sender_tx));
    let (stale_tx, stale_rx) = mpsc::unbounded_channel();
    drop(stale_rx);
    let mut sub2 = router.subscribe_session("s-race", &sender_lock);
    router.send_or_prune_persistent(
        "s-race",
        &stale_tx,
        DriverEvent::PromptCompleted {
            session_id: "s-race".into(),
            stop_reason: "end_turn".into(),
            usage: None,
        },
    );
    assert!(matches!(
        sub2.try_recv().ok(),
        Some(DriverEvent::PromptCompleted { .. })
    ));
}

#[cfg(unix)]
#[tokio::test]
async fn subprocess_runner_oversized_json_response_fails_only_matching_id() {
    use crate::runner::{JsonRpcRequest as RunnerReq, SubprocessConfig, SubprocessRunner};

    let script = r#"
IFS= read -r _req1
IFS= read -r _req2
printf '{"jsonrpc":"2.0","id":"big-1","result":"'
head -c 17000000 /dev/zero | LC_ALL=C tr '\0' 'x'
printf '"}\n'
printf '{"jsonrpc":"2.0","id":"ok-2","result":{"ok":true}}\n'
IFS= read -r _hold
"#;
    let mut runner = SubprocessRunner::spawn(SubprocessConfig::new(
        "/bin/sh",
        vec!["-c".to_string(), script.to_string()],
    ))
    .await
    .expect("spawn");

    let rx_big = runner
        .send_request(RunnerReq::new("big-1", "ping", json!({})))
        .await
        .expect("send big-1");
    let rx_ok = runner
        .send_request(RunnerReq::new("ok-2", "ping", json!({})))
        .await
        .expect("send ok-2");

    assert!(
        timeout(Duration::from_secs(15), rx_big)
            .await
            .expect("big-1 must fail fast")
            .is_err(),
        "oversized JSON response must drop only matching pending sender"
    );
    let ok_resp = timeout(Duration::from_secs(15), rx_ok)
        .await
        .expect("ok-2 must resolve")
        .expect("ok-2 oneshot ok");
    assert_eq!(ok_resp.id, "ok-2");

    runner.shutdown().await.expect("shutdown");
}
