use std::time::Duration;

use serde_json::json;
use tokio::time::timeout;

use super::parser::{parse_permission_request, translate_session_update};
use super::process::{StdioProcessConfig, StdioProcessRunner};
use super::protocol::{DriverEvent, JsonRpcNotification, JsonRpcRequest};
use super::AcpStdioDriver;

#[test]
fn permission_options_survive_null_fields_and_invalid_items() {
    let req = JsonRpcRequest {
        jsonrpc: "2.0".into(),
        id: json!(9),
        method: "session/request_permission".into(),
        params: Some(json!({
            "sessionId": "sid-null",
            "toolCall": { "toolCallId": "tc-1", "name": "write_file", "title": "Write" },
            "options": [
                { "optionId": "allow_once", "name": null, "kind": null },
                { "unexpected": 123 },
                null,
                { "optionId": "reject_once", "name": "Deny", "kind": "reject_once" }
            ]
        })),
    };
    let (_, event) = parse_permission_request(&req).expect("should parse permission request");
    match event {
        DriverEvent::PermissionRequested { options, .. } => {
            assert_eq!(
                options.len(),
                2,
                "valid options must not be wiped by one null/invalid item"
            );
            assert_eq!(options[0].option_id, "allow_once");
            assert_eq!(options[0].name, "");
            assert_eq!(options[0].kind, "");
            assert_eq!(options[1].option_id, "reject_once");
        }
        other => panic!("unexpected event: {other:?}"),
    }
}

#[test]
fn session_info_mode_and_model_updates_emit_none_when_empty_or_missing() {
    let make_notif = |update: serde_json::Value| JsonRpcNotification {
        jsonrpc: "2.0".into(),
        method: "session/update".into(),
        params: Some(json!({ "sessionId": "s1", "update": update })),
    };

    for empty_update in [
        json!({ "sessionUpdate": "session_info_update" }),
        json!({ "sessionUpdate": "session_info_update", "title": "" }),
        json!({ "sessionUpdate": "session_info_update", "title": "   " }),
        json!({ "sessionUpdate": "session_info_update", "title": null }),
        json!({ "sessionUpdate": "current_mode_update" }),
        json!({ "sessionUpdate": "current_mode_update", "currentModeId": "" }),
        json!({ "sessionUpdate": "current_mode_update", "modeId": "  " }),
        json!({ "sessionUpdate": "current_model_update" }),
        json!({ "sessionUpdate": "current_model_update", "currentModelId": "" }),
        json!({ "sessionUpdate": "current_model_update", "modelId": "  " }),
    ] {
        assert_eq!(
            translate_session_update(&make_notif(empty_update.clone())),
            None,
            "expected None for empty/missing update {empty_update}"
        );
    }
}

#[test]
fn tool_call_update_joins_multi_block_content_outputs() {
    let notif = JsonRpcNotification {
        jsonrpc: "2.0".into(),
        method: "session/update".into(),
        params: Some(json!({
            "sessionId": "s1",
            "update": {
                "sessionUpdate": "tool_call_update",
                "toolCallId": "tc-multi",
                "name": "run_command",
                "status": "completed",
                "content": [
                    { "type": "content", "content": { "type": "text", "text": "line one" } },
                    { "type": "text", "text": "line two" },
                    { "type": "content", "content": { "type": "text", "text": "line three\n" } }
                ]
            }
        })),
    };
    assert_eq!(
        translate_session_update(&notif),
        Some((
            "s1".into(),
            DriverEvent::ToolCallUpdate {
                session_id: "s1".into(),
                tool_call_id: "tc-multi".into(),
                name: "run_command".into(),
                title: None,
                status: "completed".into(),
                output: "line one\nline two\nline three\n".into(),
                kind: None,
                claude_tool_name: None,
                raw_input: None,
                parent_tool_use_id: None,
            }
        ))
    );
}

#[tokio::test]
async fn submit_prompt_rpc_error_dispatches_driver_error_to_persistent_subscriber() {
    let script = r#"
while IFS= read -r line; do
    rest=${line#*\"id\":}
    id=${rest%%,*}
    id=${id%%\}*}
    case "$line" in
        *'"method":"session/prompt"'*)
            printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32000,"message":"rate limited"}}\n' "$id"
            ;;
    esac
done
"#;
    let runner = StdioProcessRunner::spawn(StdioProcessConfig::new("/bin/sh", ["-c", script]))
        .await
        .expect("spawn");
    let driver = AcpStdioDriver::new(runner);
    let mut rx = driver.subscribe_session("s-err");

    let err = driver
        .submit_prompt("s-err", "boom")
        .await
        .expect_err("submit_prompt must fail on JSON-RPC error");
    assert!(err.to_string().contains("rate limited"));

    let ev = timeout(Duration::from_secs(2), rx.recv())
        .await
        .expect("timed out waiting for DriverEvent::Error on persistent stream")
        .expect("expected DriverEvent::Error");
    assert!(
        matches!(
            ev,
            DriverEvent::Error {
                session_id: Some(ref sid),
                ref message,
            } if sid == "s-err" && message.contains("rate limited")
        ),
        "unexpected event: {ev:?}"
    );
    driver.shutdown().await.expect("shutdown");
}
