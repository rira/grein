use serde_json::json;

use super::parser::{build_prompt_completed, parse_plan_entries, translate_session_update};
use super::*;

fn make_update_notif(update: serde_json::Value) -> JsonRpcNotification {
    JsonRpcNotification {
        jsonrpc: "2.0".into(),
        method: "session/update".into(),
        params: Some(json!({ "sessionId": "s-claude", "update": update })),
    }
}

#[test]
fn tool_call_extracts_kind_claude_tool_name_and_raw_input() {
    let notif = make_update_notif(json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "tc-claude-1",
        "name": "Bash",
        "title": "Run tests",
        "kind": "execute",
        "status": "pending",
        "rawInput": { "command": "cargo test" },
        "_meta": {
            "claudeCode": {
                "toolName": "Bash"
            }
        }
    }));

    assert_eq!(
        translate_session_update(&notif),
        Some((
            "s-claude".into(),
            DriverEvent::ToolCall {
                session_id: "s-claude".into(),
                tool_call_id: "tc-claude-1".into(),
                name: "Bash".into(),
                title: "Run tests".into(),
                args: json!({ "command": "cargo test" }),
                status: "pending".into(),
                kind: Some("execute".into()),
                claude_tool_name: Some("Bash".into()),
                raw_input: Some(json!({ "command": "cargo test" })),
            }
        ))
    );
}

#[test]
fn tool_call_and_update_check_top_level_and_nested_claude_meta() {
    let top_level_notif = JsonRpcNotification {
        jsonrpc: "2.0".into(),
        method: "session/update".into(),
        params: Some(json!({
            "sessionId": "s-claude",
            "_meta": {
                "claudeCode": {
                    "toolName": "TaskCreate"
                }
            },
            "update": {
                "sessionUpdate": "tool_call",
                "toolCallId": "tc-task-1",
                "title": "Create task",
                "kind": "think",
                "status": "pending",
                "rawInput": null
            }
        })),
    };

    assert_eq!(
        translate_session_update(&top_level_notif),
        Some((
            "s-claude".into(),
            DriverEvent::ToolCall {
                session_id: "s-claude".into(),
                tool_call_id: "tc-task-1".into(),
                name: String::new(),
                title: "Create task".into(),
                args: serde_json::Value::Null,
                status: "pending".into(),
                kind: Some("think".into()),
                claude_tool_name: Some("TaskCreate".into()),
                raw_input: None,
            }
        ))
    );

    let update_with_raw_input = JsonRpcNotification {
        jsonrpc: "2.0".into(),
        method: "session/update".into(),
        params: Some(json!({
            "sessionId": "s-claude",
            "_meta": {
                "claudeCode": {
                    "toolName": "IgnoredFallback"
                }
            },
            "update": {
                "sessionUpdate": "tool_call_update",
                "toolCallId": "tc-task-1",
                "title": "Update TodoWrite",
                "kind": "edit",
                "status": "completed",
                "rawInput": {
                    "todos": [
                        { "content": "Step 1", "status": "completed" }
                    ]
                },
                "rawOutput": { "output": "ok" },
                "_meta": {
                    "claudeCode": {
                        "toolName": "TodoWrite"
                    }
                }
            }
        })),
    };

    assert_eq!(
        translate_session_update(&update_with_raw_input),
        Some((
            "s-claude".into(),
            DriverEvent::ToolCallUpdate {
                session_id: "s-claude".into(),
                tool_call_id: "tc-task-1".into(),
                name: String::new(),
                title: Some("Update TodoWrite".into()),
                status: "completed".into(),
                output: "ok".into(),
                kind: Some("edit".into()),
                claude_tool_name: Some("TodoWrite".into()),
                raw_input: Some(json!({
                    "todos": [
                        { "content": "Step 1", "status": "completed" }
                    ]
                })),
            }
        ))
    );
}

#[test]
fn plan_parsing_distinguishes_empty_plan_from_missing_or_invalid_entries() {
    assert_eq!(parse_plan_entries(&json!({})), None);
    assert_eq!(parse_plan_entries(&json!({ "entries": null })), None);
    assert_eq!(parse_plan_entries(&json!({ "entries": "invalid" })), None);
    assert_eq!(
        parse_plan_entries(&json!({ "entries": [123, { "id": "only-id" }] })),
        None
    );

    assert_eq!(parse_plan_entries(&json!({ "entries": [] })), Some(vec![]));

    assert_eq!(
        translate_session_update(&make_update_notif(json!({
            "sessionUpdate": "plan"
        }))),
        None
    );

    assert_eq!(
        translate_session_update(&make_update_notif(json!({
            "sessionUpdate": "plan",
            "entries": []
        }))),
        Some((
            "s-claude".into(),
            DriverEvent::PlanUpdate {
                session_id: "s-claude".into(),
                entries: vec![],
            }
        ))
    );

    assert_eq!(
        parse_plan_entries(&json!({
            "entries": [
                { "id": "1", "content": "First", "status": "in_progress", "priority": "high" },
                { "id": "2", "title": "Second", "status": "cancelled", "priority": "" },
                { "id": "3", "subject": "Third", "status": "" },
                { "content": "   ", "status": "pending" }
            ]
        })),
        Some(vec![
            AcpPlanEntry {
                content: "First".into(),
                status: "in_progress".into(),
                priority: Some("high".into()),
            },
            AcpPlanEntry {
                content: "Second".into(),
                status: "cancelled".into(),
                priority: None,
            },
            AcpPlanEntry {
                content: "Third".into(),
                status: "pending".into(),
                priority: None,
            },
        ])
    );
}

#[test]
fn usage_update_and_prompt_completed_handle_claude_and_acp_telemetry() {
    assert_eq!(
        translate_session_update(&make_update_notif(json!({
            "sessionUpdate": "usage_update",
            "usedTokens": 1200,
            "contextWindow": 200000
        }))),
        Some((
            "s-claude".into(),
            DriverEvent::UsageUpdate {
                session_id: "s-claude".into(),
                used: 1200,
                size: 200000,
            }
        ))
    );

    assert_eq!(
        translate_session_update(&make_update_notif(json!({
            "sessionUpdate": "usage_update",
            "used_tokens": 500,
            "context_window": 128000
        }))),
        Some((
            "s-claude".into(),
            DriverEvent::UsageUpdate {
                session_id: "s-claude".into(),
                used: 500,
                size: 128000,
            }
        ))
    );

    let ev_with_nulls = build_prompt_completed(
        "s-claude",
        &json!({
            "stopReason": "end_turn",
            "usage": {
                "inputTokens": 100,
                "outputTokens": 40,
                "cachedReadTokens": null,
                "cachedWriteTokens": null,
                "thoughtTokens": null,
                "totalTokens": 140
            }
        }),
    );
    assert_eq!(
        ev_with_nulls,
        DriverEvent::PromptCompleted {
            session_id: "s-claude".into(),
            stop_reason: "end_turn".into(),
            usage: Some(AcpUsage {
                input_tokens: 100,
                output_tokens: 40,
                cached_read_tokens: 0,
                cached_write_tokens: 0,
                thought_tokens: 0,
                total_tokens: 140,
            }),
        }
    );

    let ev_anthropic_snake = build_prompt_completed(
        "s-claude",
        &json!({
            "stop_reason": "max_tokens",
            "_meta": {
                "usage": {
                    "input_tokens": 200,
                    "output_tokens": 80,
                    "cache_read_input_tokens": 50,
                    "cache_creation_input_tokens": 10
                }
            }
        }),
    );
    assert_eq!(
        ev_anthropic_snake,
        DriverEvent::PromptCompleted {
            session_id: "s-claude".into(),
            stop_reason: "max_tokens".into(),
            usage: Some(AcpUsage {
                input_tokens: 200,
                output_tokens: 80,
                cached_read_tokens: 50,
                cached_write_tokens: 10,
                thought_tokens: 0,
                total_tokens: 0,
            }),
        }
    );
}
