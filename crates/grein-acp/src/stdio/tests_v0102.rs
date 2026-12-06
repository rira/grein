use super::process::{read_lossy_line, StdioProcessConfig, StdioProcessRunner, MAX_FRAME_BYTES};
use super::protocol::{DriverEvent, JsonRpcMessage};
use super::AcpStdioDriver;
use tokio::io::BufReader;

#[test]
fn jsonrpc_message_deserialize_checks_error_before_result_and_rejects_malformed() {
    let err_with_null_result = serde_json::from_str::<JsonRpcMessage>(
        r#"{"jsonrpc":"2.0","id":1,"result":null,"error":{"code":-32000,"message":"err"}}"#,
    )
    .expect("error with null result must decode as Error");
    assert!(matches!(err_with_null_result, JsonRpcMessage::Error(_)));

    assert!(serde_json::from_str::<JsonRpcMessage>(
        r#"{"jsonrpc":"2.0","id":1,"result":{"ok":true},"error":{"code":-1,"message":"err"}}"#,
    )
    .is_err());

    assert!(serde_json::from_str::<JsonRpcMessage>(
        r#"{"id":1,"error":{"code":-1,"message":"missing jsonrpc"}}"#,
    )
    .is_err());

    assert!(serde_json::from_str::<JsonRpcMessage>(
        r#"{"jsonrpc":"2.0","id":null,"method":"ping"}"#,
    )
    .is_err());
}

#[tokio::test]
async fn read_lossy_line_caps_oversized_frames_and_shrinks_buffer() {
    let mut payload = vec![b'a'; MAX_FRAME_BYTES + 128];
    payload.push(b'\n');
    payload.extend_from_slice(b"{\"jsonrpc\":\"2.0\",\"method\":\"ok\"}\n");

    let mut reader = BufReader::new(&payload[..]);
    let mut buf = Vec::new();
    let line = read_lossy_line(&mut reader, &mut buf)
        .await
        .expect("should skip oversized frame and read next valid line");
    assert_eq!(line, "{\"jsonrpc\":\"2.0\",\"method\":\"ok\"}");
    assert!(buf.capacity() <= 64 * 1024);
}

#[tokio::test]
async fn read_lossy_line_preserves_invalid_utf8_and_multiline_boundaries() {
    let payload = b"first \xff\xfe line\r\nsecond line\n";
    let mut reader = BufReader::new(&payload[..]);
    let mut buf = Vec::new();

    let first = read_lossy_line(&mut reader, &mut buf)
        .await
        .expect("first line");
    assert_eq!(first, "first \u{FFFD}\u{FFFD} line");

    let second = read_lossy_line(&mut reader, &mut buf)
        .await
        .expect("second line");
    assert_eq!(second, "second line");

    assert_eq!(read_lossy_line(&mut reader, &mut buf).await, None);
}

#[tokio::test]
async fn submit_prompt_buffers_prompt_completed_when_subscribed_late() {
    let runner = StdioProcessRunner::spawn(StdioProcessConfig::new(
        "/bin/sh",
        [
            "-c",
            r#"while IFS= read -r line; do
                rest=${line#*\"id\":}
                id=${rest%%,*}
                id=${id%%\}*}
                case "$line" in
                    *'"method":"session/prompt"'*)
                        printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn"}}\n' "$id"
                        ;;
                esac
            done"#,
        ],
    ))
    .await
    .expect("spawn sh");
    let driver = AcpStdioDriver::new(runner);

    driver
        .submit_prompt("late-sess", "hello")
        .await
        .expect("submit_prompt");
    let mut rx = driver.subscribe_session("late-sess");
    let ev = tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv())
        .await
        .expect("recv timeout")
        .expect("PromptCompleted must be buffered in early_events");
    assert!(matches!(
        ev,
        DriverEvent::PromptCompleted { ref session_id, ref stop_reason, .. }
            if session_id == "late-sess" && stop_reason == "end_turn"
    ));
    driver.shutdown().await.expect("shutdown");
}
