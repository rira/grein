use super::process::{
    LossyBoundedLineCodec, LossyLineReader, StdioProcessConfig, StdioProcessRunner,
    MAX_FRAME_BYTES, SHRINK_BUF_CAPACITY,
};
use super::protocol::{DriverEvent, JsonRpcMessage};
use super::AcpStdioDriver;
use tokio_util::bytes::BytesMut;
use tokio_util::codec::Decoder;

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
async fn lossy_line_reader_caps_oversized_frames_and_shrinks_buffer() {
    let mut payload = vec![b'a'; MAX_FRAME_BYTES + 128];
    payload.push(b'\n');
    payload.extend_from_slice(b"{\"jsonrpc\":\"2.0\",\"method\":\"ok\"}\n");

    let mut reader = LossyLineReader::new(&payload[..]);
    let line = reader
        .next_line()
        .await
        .expect("should skip oversized frame and read next valid line");
    assert_eq!(line, "{\"jsonrpc\":\"2.0\",\"method\":\"ok\"}");
    assert!(
        reader.buf.capacity() <= SHRINK_BUF_CAPACITY,
        "buffer capacity {} exceeded SHRINK_BUF_CAPACITY",
        reader.buf.capacity()
    );
}

#[tokio::test]
async fn lossy_line_reader_preserves_invalid_utf8_multiline_and_eof_without_newline() {
    let payload = b"first \xff\xfe line\r\nsecond line\ntrailing_no_newline";
    let mut reader = LossyLineReader::new(&payload[..]);

    let first = reader.next_line().await.expect("first line");
    assert_eq!(first, "first \u{FFFD}\u{FFFD} line");

    let second = reader.next_line().await.expect("second line");
    assert_eq!(second, "second line");

    let third = reader.next_line().await.expect("eof line without newline");
    assert_eq!(third, "trailing_no_newline");

    assert_eq!(reader.next_line().await, None);
}

#[test]
fn lossy_bounded_line_codec_discards_streaming_oversized_frame_and_shrinks() {
    let mut codec = LossyBoundedLineCodec::new();
    let mut buf = BytesMut::new();

    // First chunk exceeds MAX_FRAME_BYTES without a newline -> enters discarding state
    buf.extend_from_slice(&vec![b'x'; MAX_FRAME_BYTES + 64]);
    assert_eq!(
        codec.decode(&mut buf).expect("decode oversized chunk"),
        None
    );
    assert!(buf.is_empty());
    assert!(buf.capacity() <= SHRINK_BUF_CAPACITY);

    // Continuation chunk still inside the oversized line -> discarded up to '\n', then decodes next
    buf.extend_from_slice(b"still_oversized\nvalid_after\n");
    assert_eq!(
        codec.decode(&mut buf).expect("decode after newline"),
        Some("valid_after".to_string())
    );
    assert!(buf.capacity() <= SHRINK_BUF_CAPACITY);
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
