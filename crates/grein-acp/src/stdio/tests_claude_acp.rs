use serde_json::json;

use super::parser::{
    build_prompt_completed, parse_permission_request, parse_plan_entries, translate_session_update,
};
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
                parent_tool_use_id: None,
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
                parent_tool_use_id: None,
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
                parent_tool_use_id: None,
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
                parent_tool_use_id: None,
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
                parent_tool_use_id: None,
            }
        ))
    );

    assert_eq!(
        translate_session_update(&make_update_notif(json!({
            "sessionUpdate": "usage_update",
            "totalTokens": 2_400_000,
            "contextWindow": 1_000_000,
            "parent_tool_use_id": "tu-parent-1"
        }))),
        Some((
            "s-claude".into(),
            DriverEvent::UsageUpdate {
                session_id: "s-claude".into(),
                used: 0,
                size: 1_000_000,
                parent_tool_use_id: Some("tu-parent-1".into()),
            }
        ))
    );

    assert_eq!(
        translate_session_update(&make_update_notif(json!({
            "sessionUpdate": "usage_update",
            "used": 80_000,
            "size": 1_000_000,
            "_meta": { "claudeCode": { "parentToolUseId": "tu-meta-2" } }
        }))),
        Some((
            "s-claude".into(),
            DriverEvent::UsageUpdate {
                session_id: "s-claude".into(),
                used: 80_000,
                size: 1_000_000,
                parent_tool_use_id: Some("tu-meta-2".into()),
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

#[test]
fn tool_call_and_update_extract_parent_tool_use_id_precedence_and_normalization() {
    let make_params_notif = |params: serde_json::Value| JsonRpcNotification {
        jsonrpc: "2.0".into(),
        method: "session/update".into(),
        params: Some(params),
    };

    // 1. update._meta.claudeCode.parentToolUseId takes precedence over all lower fallbacks and trims whitespace
    let update_meta_camel = make_params_notif(json!({
        "sessionId": "s-claude",
        "parentToolUseId": "params-top",
        "_meta": {
            "claudeCode": {
                "parentToolUseId": "params-meta"
            }
        },
        "update": {
            "sessionUpdate": "tool_call",
            "toolCallId": "tc-1",
            "name": "Bash",
            "title": "Child command",
            "status": "pending",
            "parentToolUseId": "update-top",
            "_meta": {
                "claudeCode": {
                    "parentToolUseId": "  parent-update-meta  ",
                    "parent_tool_use_id": "parent-update-snake"
                }
            }
        }
    }));
    match translate_session_update(&update_meta_camel) {
        Some((
            _,
            DriverEvent::ToolCall {
                parent_tool_use_id, ..
            },
        )) => {
            assert_eq!(parent_tool_use_id.as_deref(), Some("parent-update-meta"));
        }
        other => panic!("expected ToolCall, got {other:?}"),
    }

    // 1b. update._meta.claudeCode.parent_tool_use_id snake_case fallback on tool_call_update
    let update_meta_snake = make_update_notif(json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": "tc-1",
        "name": "Bash",
        "status": "completed",
        "_meta": {
            "claudeCode": {
                "parentToolUseId": "   ",
                "parent_tool_use_id": " parent-snake-1 "
            }
        }
    }));
    match translate_session_update(&update_meta_snake) {
        Some((
            _,
            DriverEvent::ToolCallUpdate {
                parent_tool_use_id, ..
            },
        )) => {
            assert_eq!(parent_tool_use_id.as_deref(), Some("parent-snake-1"));
        }
        other => panic!("expected ToolCallUpdate, got {other:?}"),
    }

    // 2. params._meta.claudeCode.parentToolUseId fallback over update.parentToolUseId and params.parentToolUseId
    let params_meta = make_params_notif(json!({
        "sessionId": "s-claude",
        "parentToolUseId": "params-top",
        "_meta": {
            "claudeCode": {
                "parentToolUseId": "parent-params-meta"
            }
        },
        "update": {
            "sessionUpdate": "tool_call_update",
            "toolCallId": "tc-2",
            "name": "Read",
            "status": "in_progress",
            "parentToolUseId": "update-top"
        }
    }));
    match translate_session_update(&params_meta) {
        Some((
            _,
            DriverEvent::ToolCallUpdate {
                parent_tool_use_id, ..
            },
        )) => {
            assert_eq!(parent_tool_use_id.as_deref(), Some("parent-params-meta"));
        }
        other => panic!("expected ToolCallUpdate, got {other:?}"),
    }

    // 3. update.parentToolUseId fallback over params.parentToolUseId
    let update_direct = make_params_notif(json!({
        "sessionId": "s-claude",
        "parentToolUseId": "params-top",
        "update": {
            "sessionUpdate": "tool_call",
            "toolCallId": "tc-3",
            "name": "Glob",
            "title": "Search",
            "status": "pending",
            "parentToolUseId": "  parent-update-direct  "
        }
    }));
    match translate_session_update(&update_direct) {
        Some((
            _,
            DriverEvent::ToolCall {
                parent_tool_use_id, ..
            },
        )) => {
            assert_eq!(parent_tool_use_id.as_deref(), Some("parent-update-direct"));
        }
        other => panic!("expected ToolCall, got {other:?}"),
    }

    // 4. params.parentToolUseId fallback when update and _meta omit it
    let params_direct = make_params_notif(json!({
        "sessionId": "s-claude",
        "parentToolUseId": " parent-params-direct ",
        "update": {
            "sessionUpdate": "tool_call_update",
            "toolCallId": "tc-4",
            "name": "Grep",
            "status": "completed"
        }
    }));
    match translate_session_update(&params_direct) {
        Some((
            _,
            DriverEvent::ToolCallUpdate {
                parent_tool_use_id, ..
            },
        )) => {
            assert_eq!(parent_tool_use_id.as_deref(), Some("parent-params-direct"));
        }
        other => panic!("expected ToolCallUpdate, got {other:?}"),
    }

    // 5. Blank or whitespace-only values normalize to None across both variants
    let blank_tool_call = make_params_notif(json!({
        "sessionId": "s-claude",
        "parentToolUseId": "   ",
        "_meta": { "claudeCode": { "parentToolUseId": "" } },
        "update": {
            "sessionUpdate": "tool_call",
            "toolCallId": "tc-5",
            "name": "Edit",
            "title": "Edit",
            "status": "pending",
            "parentToolUseId": "\t\n ",
            "_meta": { "claudeCode": { "parentToolUseId": "  ", "parent_tool_use_id": "" } }
        }
    }));
    match translate_session_update(&blank_tool_call) {
        Some((
            _,
            DriverEvent::ToolCall {
                parent_tool_use_id, ..
            },
        )) => {
            assert_eq!(parent_tool_use_id, None);
        }
        other => panic!("expected ToolCall, got {other:?}"),
    }

    let blank_tool_call_update = make_update_notif(json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": "tc-6",
        "name": "Edit",
        "status": "completed",
        "parentToolUseId": "   "
    }));
    match translate_session_update(&blank_tool_call_update) {
        Some((
            _,
            DriverEvent::ToolCallUpdate {
                parent_tool_use_id, ..
            },
        )) => {
            assert_eq!(parent_tool_use_id, None);
        }
        other => panic!("expected ToolCallUpdate, got {other:?}"),
    }
}

#[test]
fn permission_request_extracts_kind_and_claude_tool_name() {
    let nested = JsonRpcRequest {
        jsonrpc: "2.0".into(),
        id: json!("perm-nested"),
        method: "session/request_permission".into(),
        params: Some(json!({
            "sessionId": "s-claude",
            "toolCall": {
                "toolCallId": "tc-perm-1",
                "name": "Bash",
                "title": "sed -n '1,80p' src/main.rs",
                "kind": "execute",
                "rawInput": { "command": "sed -n '1,80p' src/main.rs" },
                "_meta": { "claudeCode": { "toolName": "Bash" } }
            },
            "options": [
                { "optionId": "allow_once", "name": "Allow", "kind": "allow_once" }
            ]
        })),
    };

    assert_eq!(
        parse_permission_request(&nested),
        Some((
            "s-claude".into(),
            DriverEvent::PermissionRequested {
                request_id: json!("perm-nested"),
                session_id: "s-claude".into(),
                tool_call_id: "tc-perm-1".into(),
                tool_name: "Bash".into(),
                title: "sed -n '1,80p' src/main.rs".into(),
                args: json!({ "command": "sed -n '1,80p' src/main.rs" }),
                kind: Some("execute".into()),
                claude_tool_name: Some("Bash".into()),
                options: vec![AcpPermissionOption {
                    option_id: "allow_once".into(),
                    name: "Allow".into(),
                    kind: "allow_once".into(),
                }],
            }
        ))
    );

    let top_level = JsonRpcRequest {
        jsonrpc: "2.0".into(),
        id: json!(42),
        method: "session/request_permission".into(),
        params: Some(json!({
            "sessionId": "s-claude",
            "kind": "read",
            "_meta": { "claudeCode": { "toolName": "Read" } },
            "toolCall": {
                "toolCallId": "tc-perm-2",
                "name": "",
                "title": "Read file",
                "rawInput": { "file_path": "Cargo.toml" }
            },
            "options": []
        })),
    };

    match parse_permission_request(&top_level) {
        Some((
            sid,
            DriverEvent::PermissionRequested {
                kind,
                claude_tool_name,
                ..
            },
        )) => {
            assert_eq!(sid, "s-claude");
            assert_eq!(kind.as_deref(), Some("read"));
            assert_eq!(claude_tool_name.as_deref(), Some("Read"));
        }
        other => panic!("expected PermissionRequested, got {other:?}"),
    }
}
