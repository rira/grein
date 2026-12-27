use std::path::Path;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::json;
use tokio::sync::mpsc;
use tokio::time::timeout;

use super::parser::{
    parse_config_options_result, parse_initialize_result, parse_session_info,
    translate_session_update,
};
use super::*;
use crate::driver::AcpImageAttachment;

fn make_update_notif(session_id: &str, update: serde_json::Value) -> JsonRpcNotification {
    JsonRpcNotification {
        jsonrpc: "2.0".into(),
        method: "session/update".into(),
        params: Some(json!({ "sessionId": session_id, "update": update })),
    }
}

#[test]
fn parses_grouped_and_boolean_config_options_and_id_aliases() {
    let payload = json!({
        "sessionId": "sid-v08",
        "models": {
            "currentModelId": "claude-sonnet-4",
            "availableModels": [
                { "id": "claude-sonnet-4", "name": "Claude Sonnet 4" },
                { "modelId": "claude-haiku-4" }
            ]
        },
        "modes": {
            "currentModeId": "code",
            "availableModes": [
                { "modeId": "code", "name": "Code" },
                { "id": "plan" }
            ]
        },
        "configOptions": [
            {
                "id": "model",
                "name": "Model",
                "category": "model",
                "currentValue": "claude-sonnet-4",
                "options": [
                    {
                        "group": "anthropic",
                        "name": "Anthropic",
                        "options": [
                            {
                                "value": "claude-sonnet-4",
                                "name": "Claude Sonnet 4",
                                "description": "Balanced"
                            },
                            {
                                "value": "claude-opus-4",
                                "name": "Claude Opus 4"
                            }
                        ]
                    },
                    {
                        "value": "custom-local",
                        "name": "Local Model"
                    }
                ]
            },
            {
                "id": "auto_approve",
                "currentValue": true
            },
            {
                "id": "max_turns",
                "name": "Max Turns",
                "current_value": 12,
                "options": null
            },
            {
                "id": "optional_flag",
                "name": null,
                "value": null
            }
        ]
    });

    let info = parse_session_info(&payload).expect("session info should parse");
    assert_eq!(
        info.available_models,
        vec![
            AcpModelOption {
                model_id: "claude-sonnet-4".into(),
                name: "Claude Sonnet 4".into(),
                description: None,
            },
            AcpModelOption {
                model_id: "claude-haiku-4".into(),
                name: String::new(),
                description: None,
            },
        ]
    );
    assert_eq!(
        info.available_modes,
        vec![
            AcpModeOption {
                id: "code".into(),
                name: "Code".into(),
                description: None,
            },
            AcpModeOption {
                id: "plan".into(),
                name: String::new(),
                description: None,
            },
        ]
    );
    assert_eq!(
        info.config_options,
        vec![
            AcpConfigOption {
                id: "model".into(),
                name: "Model".into(),
                category: Some("model".into()),
                current_value: "claude-sonnet-4".into(),
                options: vec![
                    AcpConfigChoice {
                        value: "claude-sonnet-4".into(),
                        name: "Claude Sonnet 4".into(),
                        description: Some("Balanced".into()),
                    },
                    AcpConfigChoice {
                        value: "claude-opus-4".into(),
                        name: "Claude Opus 4".into(),
                        description: None,
                    },
                    AcpConfigChoice {
                        value: "custom-local".into(),
                        name: "Local Model".into(),
                        description: None,
                    },
                ],
            },
            AcpConfigOption {
                id: "auto_approve".into(),
                name: String::new(),
                category: None,
                current_value: "true".into(),
                options: Vec::new(),
            },
            AcpConfigOption {
                id: "max_turns".into(),
                name: "Max Turns".into(),
                category: None,
                current_value: "12".into(),
                options: Vec::new(),
            },
            AcpConfigOption {
                id: "optional_flag".into(),
                name: String::new(),
                category: None,
                current_value: String::new(),
                options: Vec::new(),
            },
        ]
    );

    let set_resp = json!({
        "configOptions": [
            {
                "id": "sandbox",
                "name": "Sandbox",
                "currentValue": false,
                "options": [
                    {
                        "group": "modes",
                        "name": "Modes",
                        "options": [
                            { "value": false, "name": "Disabled" },
                            { "value": true, "name": "Enabled" }
                        ]
                    }
                ]
            }
        ]
    });
    let parsed_opts = parse_config_options_result(&set_resp).expect("configOptions should parse");
    assert_eq!(parsed_opts.len(), 1);
    assert_eq!(parsed_opts[0].current_value, "false");
    assert_eq!(parsed_opts[0].options.len(), 2);
    assert_eq!(parsed_opts[0].options[0].value, "false");
    assert_eq!(parsed_opts[0].options[1].value, "true");
}

#[test]
fn translates_config_options_update_and_current_model_update() {
    let cfg_notif = make_update_notif(
        "s-v08",
        json!({
            "sessionUpdate": "config_options_update",
            "configOptions": [
                {
                    "id": "approval_mode",
                    "name": "Approval Mode",
                    "currentValue": true
                }
            ]
        }),
    );
    assert_eq!(
        translate_session_update(&cfg_notif),
        Some((
            "s-v08".into(),
            DriverEvent::ConfigOptionUpdate {
                session_id: "s-v08".into(),
                config_options: vec![AcpConfigOption {
                    id: "approval_mode".into(),
                    name: "Approval Mode".into(),
                    category: None,
                    current_value: "true".into(),
                    options: Vec::new(),
                }],
            }
        ))
    );

    let model_notif = make_update_notif(
        "s-v08",
        json!({
            "sessionUpdate": "current_model_update",
            "currentModelId": "claude-opus-4-1"
        }),
    );
    assert_eq!(
        translate_session_update(&model_notif),
        Some((
            "s-v08".into(),
            DriverEvent::CurrentModelUpdate {
                session_id: "s-v08".into(),
                model_id: "claude-opus-4-1".into(),
            }
        ))
    );

    let model_alias_notif = make_update_notif(
        "s-v08",
        json!({
            "sessionUpdate": "current_model_update",
            "modelId": "gemini-2.5-pro"
        }),
    );
    assert_eq!(
        translate_session_update(&model_alias_notif),
        Some((
            "s-v08".into(),
            DriverEvent::CurrentModelUpdate {
                session_id: "s-v08".into(),
                model_id: "gemini-2.5-pro".into(),
            }
        ))
    );
}

#[test]
fn parses_prompt_capabilities_image_from_initialize_result() {
    let with_image = json!({
        "protocolVersion": 1,
        "agentCapabilities": {
            "promptCapabilities": {
                "image": true
            }
        }
    });
    let parsed = parse_initialize_result(&with_image).expect("initialize should parse");
    assert!(parsed.supports_image_prompts);

    let without_image = json!({
        "protocolVersion": 1,
        "agentCapabilities": {}
    });
    let parsed_default = parse_initialize_result(&without_image).expect("initialize should parse");
    assert!(!parsed_default.supports_image_prompts);
}

struct SubmitOnlyStub;

#[async_trait]
impl AgentDriver for SubmitOnlyStub {
    fn is_running(&self) -> bool {
        true
    }
    async fn initialize(&self) -> Result<AcpInitializeResult, AgentDriverError> {
        unreachable!()
    }
    async fn authenticate(&self, _method_id: &str) -> Result<(), AgentDriverError> {
        unreachable!()
    }
    async fn new_session(
        &self,
        _cwd: &Path,
        _system_prompt_append: Option<&str>,
    ) -> Result<AcpSessionInfo, AgentDriverError> {
        unreachable!()
    }
    async fn send_prompt(
        &self,
        _session_id: &str,
        _prompt: &str,
    ) -> Result<mpsc::UnboundedReceiver<DriverEvent>, AgentDriverError> {
        unreachable!()
    }
    async fn submit_prompt(
        &self,
        _session_id: &str,
        _prompt: &str,
    ) -> Result<(), AgentDriverError> {
        Ok(())
    }
    async fn respond_permission(
        &self,
        _request_id: serde_json::Value,
        _option_id: Option<&str>,
    ) -> Result<(), AgentDriverError> {
        unreachable!()
    }
    async fn cancel_session(&self, _session_id: &str) -> Result<(), AgentDriverError> {
        unreachable!()
    }
    async fn close_session(&self, _session_id: &str) -> Result<(), AgentDriverError> {
        unreachable!()
    }
    async fn shutdown(&self) -> Result<(), AgentDriverError> {
        unreachable!()
    }
}

#[tokio::test]
async fn default_submit_prompt_with_images_delegates_empty_and_rejects_non_empty() {
    let stub = SubmitOnlyStub;
    stub.submit_prompt_with_images("s1", "hello", &[])
        .await
        .expect("empty images should delegate to submit_prompt");

    let img = AcpImageAttachment {
        mime_type: "image/png".into(),
        data_base64: "iVBORw0KGgo=".into(),
    };
    let err = stub
        .submit_prompt_with_images("s1", "hello", &[img])
        .await
        .expect_err("non-empty images should return Unsupported");
    assert!(matches!(err, AgentDriverError::Unsupported(_)));
}

#[tokio::test]
async fn subscribe_session_replays_buffered_early_events_and_caps_queue_at_64() {
    let script = r#"
while IFS= read -r line; do
    rest=${line#*\"id\":}
    id=${rest%%,*}
    id=${id%%\}*}
    case "$line" in
        *'"method":"session/new"'*)
            printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"sess-early"}}\n' "$id"
            i=1
            while [ "$i" -le 70 ]; do
                printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"sess-early","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"chunk-%d"}}}}\n' "$i"
                i=$((i + 1))
            done
            printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"sess-other","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"other-1"}}}}\n'
            printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"sess-barrier","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"ready"}}}}\n'
            ;;
        *'"method":"session/prompt"'*)
            printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"sess-early","update":{"sessionUpdate":"current_model_update","currentModelId":"model-after"}}}\n'
            printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn"}}\n' "$id"
            ;;
    esac
done
"#;
    let config = StdioProcessConfig::new("sh", vec!["-c".to_string(), script.to_string()]);
    let runner = StdioProcessRunner::spawn(config).await.expect("spawn");
    let driver = AcpStdioDriver::new(runner);

    let info = driver
        .new_session(Path::new("/tmp"), None)
        .await
        .expect("new_session");
    assert_eq!(info.session_id, "sess-early");

    let mut rx_barrier = driver.subscribe_session("sess-barrier");
    let barrier_ev = timeout(Duration::from_secs(2), rx_barrier.recv())
        .await
        .expect("timed out waiting for early-event FIFO barrier")
        .expect("barrier event expected");
    assert_eq!(
        barrier_ev,
        DriverEvent::StreamChunk {
            session_id: "sess-barrier".into(),
            text: "ready".into(),
            parent_tool_use_id: None,
        }
    );

    let mut rx = driver.subscribe_session("sess-early");
    let mut replayed = Vec::new();
    for _ in 0..64 {
        let ev = timeout(Duration::from_secs(2), rx.recv())
            .await
            .expect("timed out reading replayed early event")
            .expect("event expected");
        replayed.push(ev);
    }
    assert!(
        rx.try_recv().is_err(),
        "only 64 capped early events should be buffered for sess-early"
    );

    let expected: Vec<DriverEvent> = (7..=70)
        .map(|i| DriverEvent::StreamChunk {
            session_id: "sess-early".into(),
            text: format!("chunk-{i}"),
            parent_tool_use_id: None,
        })
        .collect();
    assert_eq!(replayed, expected);

    // Live events after subscribe_session continue to arrive in order.
    driver
        .submit_prompt("sess-early", "go")
        .await
        .expect("submit_prompt");
    let live_model = timeout(Duration::from_secs(2), rx.recv())
        .await
        .expect("timed out live model update")
        .expect("live model event");
    assert_eq!(
        live_model,
        DriverEvent::CurrentModelUpdate {
            session_id: "sess-early".into(),
            model_id: "model-after".into(),
        }
    );
    let completed = timeout(Duration::from_secs(2), rx.recv())
        .await
        .expect("timed out prompt completed")
        .expect("completed event");
    assert!(matches!(completed, DriverEvent::PromptCompleted { .. }));

    // Unrelated session's early event remained isolated in its own queue.
    let mut rx_other = driver.subscribe_session("sess-other");
    let other_ev = timeout(Duration::from_secs(2), rx_other.recv())
        .await
        .expect("timed out other early event")
        .expect("other event");
    assert_eq!(
        other_ev,
        DriverEvent::StreamChunk {
            session_id: "sess-other".into(),
            text: "other-1".into(),
            parent_tool_use_id: None,
        }
    );

    driver.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn submit_prompt_with_images_sends_text_and_image_content_blocks() {
    let unique = format!(
        "grein-acp-img-{}-{}.jsonl",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    );
    let capture_path = std::env::temp_dir().join(unique);
    let _ = std::fs::remove_file(&capture_path);

    let script = r#"
while IFS= read -r line; do
    printf '%s\n' "$line" >> "$CAPTURE_FILE"
    rest=${line#*\"id\":}
    id=${rest%%,*}
    id=${id%%\}*}
    case "$line" in
        *'"method":"session/prompt"'*)
            printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn"}}\n' "$id"
            ;;
    esac
done
"#;
    let config = StdioProcessConfig::new("sh", vec!["-c".to_string(), script.to_string()])
        .with_env([(
            "CAPTURE_FILE".to_string(),
            capture_path.to_string_lossy().into_owned(),
        )]);
    let runner = StdioProcessRunner::spawn(config).await.expect("spawn");
    let driver = AcpStdioDriver::new(runner);

    let images = vec![AcpImageAttachment {
        mime_type: "image/png".into(),
        data_base64: "AQID".into(),
    }];
    driver
        .submit_prompt_with_images("sess-img", "describe this", &images)
        .await
        .expect("submit_prompt_with_images with text");

    driver
        .submit_prompt_with_images("sess-img", "", &images)
        .await
        .expect("submit_prompt_with_images without text");

    let trait_driver: &dyn AgentDriver = &driver;
    trait_driver
        .submit_prompt_with_images("sess-img", "via trait", &images)
        .await
        .expect("trait submit_prompt_with_images");

    driver.shutdown().await.expect("shutdown");

    let captured = std::fs::read_to_string(&capture_path).expect("capture file");
    let _ = std::fs::remove_file(&capture_path);
    let frames: Vec<serde_json::Value> = captured
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).expect("valid json"))
        .collect();
    assert_eq!(frames.len(), 3);
    assert_eq!(frames[0]["method"], "session/prompt");
    assert_eq!(
        frames[0]["params"],
        json!({
            "sessionId": "sess-img",
            "prompt": [
                { "type": "text", "text": "describe this" },
                { "type": "image", "data": "AQID", "mimeType": "image/png" }
            ]
        })
    );
    assert_eq!(
        frames[1]["params"],
        json!({
            "sessionId": "sess-img",
            "prompt": [
                { "type": "image", "data": "AQID", "mimeType": "image/png" }
            ]
        })
    );
    assert_eq!(
        frames[2]["params"],
        json!({
            "sessionId": "sess-img",
            "prompt": [
                { "type": "text", "text": "via trait" },
                { "type": "image", "data": "AQID", "mimeType": "image/png" }
            ]
        })
    );
}
