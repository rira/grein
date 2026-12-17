use super::protocol::{
    AcpConfigOption, AcpInitializeResult, AcpMcpCapabilities, AcpPermissionOption, AcpPlanEntry,
    AcpSessionCapabilities, AcpSessionInfo, AcpSessionSummary, AcpSlashCommand, DriverEvent,
    JsonRpcNotification, JsonRpcRequest, StdioRunnerError,
};
use super::provider_ext::{
    default_provider_extension, extract_prompt_usage, non_empty_str, trimmed_non_empty_str,
};

pub(super) fn format_rpc_error(err: &serde_json::Value) -> String {
    if let Some(msg) = err.get("message").and_then(|v| v.as_str()) {
        if let Some(code) = err.get("code").and_then(|v| v.as_i64()) {
            return format!("JSON-RPC error {code}: {msg}");
        }
        return msg.to_string();
    }
    err.to_string()
}

fn parse_capability_flag(val: Option<&serde_json::Value>) -> bool {
    match val {
        Some(serde_json::Value::Bool(b)) => *b,
        Some(serde_json::Value::Object(map)) => map
            .get("supported")
            .and_then(|v| v.as_bool())
            .unwrap_or(true),
        _ => false,
    }
}

pub(super) fn parse_initialize_result(
    result: &serde_json::Value,
) -> Result<AcpInitializeResult, StdioRunnerError> {
    let protocol_version = result
        .get("protocolVersion")
        .and_then(|v| v.as_u64())
        .ok_or_else(|| {
            StdioRunnerError::CommunicationError(
                "initialize response missing protocolVersion".into(),
            )
        })?;
    let agent_name = result
        .pointer("/agentInfo/name")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let agent_version = result
        .pointer("/agentInfo/version")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let supports_system_prompt_append =
        default_provider_extension().supports_system_prompt_append(result);
    let supports_image_prompts = result
        .pointer("/agentCapabilities/promptCapabilities/image")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let load_session = result
        .pointer("/agentCapabilities/loadSession")
        .or_else(|| result.pointer("/agentCapabilities/load_session"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let session_caps_val = result
        .pointer("/agentCapabilities/sessionCapabilities")
        .or_else(|| result.pointer("/agentCapabilities/session_capabilities"));
    let session_capabilities = AcpSessionCapabilities {
        list: parse_capability_flag(session_caps_val.and_then(|v| v.get("list"))),
        load: parse_capability_flag(session_caps_val.and_then(|v| v.get("load"))),
        resume: parse_capability_flag(session_caps_val.and_then(|v| v.get("resume"))),
        fork: parse_capability_flag(session_caps_val.and_then(|v| v.get("fork"))),
    };
    let mcp_capabilities = result
        .pointer("/agentCapabilities/mcpCapabilities")
        .filter(|v| v.is_object())
        .and_then(|v| serde_json::from_value::<AcpMcpCapabilities>(v.clone()).ok());
    let auth_method_ids = result
        .get("authMethods")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|item| item.get("id").and_then(|v| v.as_str()).map(str::to_string))
                .collect()
        })
        .unwrap_or_default();

    Ok(AcpInitializeResult {
        protocol_version,
        agent_name,
        agent_version,
        supports_system_prompt_append,
        supports_image_prompts,
        load_session,
        session_capabilities,
        mcp_capabilities,
        auth_method_ids,
    })
}

fn parse_available_commands(value: Option<&serde_json::Value>) -> Vec<AcpSlashCommand> {
    let Some(arr) = value.and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|item| {
            let name = trimmed_non_empty_str(item.get("name"))?;
            let description = item
                .get("description")
                .and_then(|v| v.as_str())
                .map(str::to_string)
                .unwrap_or_default();
            let arg_hint = trimmed_non_empty_str(item.pointer("/input/hint"))
                .or_else(|| trimmed_non_empty_str(item.get("argHint")))
                .or_else(|| trimmed_non_empty_str(item.get("arg_hint")));
            Some(AcpSlashCommand {
                name,
                description,
                arg_hint,
            })
        })
        .collect()
}

fn parse_json_vec<T: serde::de::DeserializeOwned>(value: Option<&serde_json::Value>) -> Vec<T> {
    value
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|item| match serde_json::from_value::<T>(item.clone()) {
                    Ok(parsed) => Some(parsed),
                    Err(err) => {
                        tracing::debug!(
                            error = %err,
                            item = %item,
                            "skipping unparseable ACP array item"
                        );
                        None
                    }
                })
                .collect()
        })
        .unwrap_or_default()
}

pub(super) fn parse_config_options_result(
    result: &serde_json::Value,
) -> Result<Vec<AcpConfigOption>, StdioRunnerError> {
    match result.get("configOptions") {
        None | Some(serde_json::Value::Null) => Ok(Vec::new()),
        Some(v) if v.is_array() => Ok(parse_json_vec(Some(v))),
        Some(_) => Err(StdioRunnerError::CommunicationError(
            "session/set_config_option response configOptions must be an array".into(),
        )),
    }
}

pub(super) fn parse_session_list_result(
    result: &serde_json::Value,
) -> Result<Vec<AcpSessionSummary>, StdioRunnerError> {
    match result.get("sessions") {
        None | Some(serde_json::Value::Null) => Ok(Vec::new()),
        Some(v) if v.is_array() => Ok(parse_json_vec::<AcpSessionSummary>(Some(v))
            .into_iter()
            .filter(|s| !s.session_id.trim().is_empty())
            .collect()),
        Some(_) => Err(StdioRunnerError::CommunicationError(
            "session/list response sessions must be an array".into(),
        )),
    }
}

pub(super) fn parse_session_info(
    result: &serde_json::Value,
) -> Result<AcpSessionInfo, StdioRunnerError> {
    parse_session_info_with_fallback(result, None)
}

pub(super) fn parse_session_info_with_fallback(
    result: &serde_json::Value,
    fallback_session_id: Option<&str>,
) -> Result<AcpSessionInfo, StdioRunnerError> {
    let session_id = result
        .get("sessionId")
        .or_else(|| result.get("session_id"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| fallback_session_id.map(str::trim).filter(|s| !s.is_empty()))
        .ok_or_else(|| {
            StdioRunnerError::CommunicationError("session response missing sessionId".into())
        })?
        .to_string();
    let current_model_id = result
        .pointer("/models/currentModelId")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let current_mode_id = result
        .pointer("/modes/currentModeId")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let available_models = parse_json_vec(result.pointer("/models/availableModels"));
    let available_modes = parse_json_vec(result.pointer("/modes/availableModes"));
    let config_options = parse_json_vec(result.get("configOptions"));
    let available_commands = parse_available_commands(
        result
            .get("availableCommands")
            .or_else(|| result.get("available_commands")),
    );

    Ok(AcpSessionInfo {
        session_id,
        current_model_id,
        current_mode_id,
        available_models,
        available_modes,
        config_options,
        available_commands,
    })
}

pub(super) fn build_prompt_completed(session_id: &str, result: &serde_json::Value) -> DriverEvent {
    let stop_reason = result
        .get("stopReason")
        .or_else(|| result.get("stop_reason"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("end_turn")
        .to_string();
    let usage = extract_prompt_usage(default_provider_extension(), result);
    DriverEvent::PromptCompleted {
        session_id: session_id.to_string(),
        stop_reason,
        usage,
    }
}

fn str_field(value: &serde_json::Value, key: &str) -> String {
    value
        .get(key)
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .unwrap_or_default()
}

fn extract_claude_tool_name(
    params: &serde_json::Value,
    update: &serde_json::Value,
) -> Option<String> {
    default_provider_extension().extract_tool_name(params, update)
}

fn extract_parent_tool_use_id(
    params: &serde_json::Value,
    update: &serde_json::Value,
) -> Option<String> {
    default_provider_extension()
        .extract_parent_tool_use_id(params, update)
        .or_else(|| {
            [
                update.get("parentToolUseId"),
                update.get("parent_tool_use_id"),
                params.get("parentToolUseId"),
                params.get("parent_tool_use_id"),
            ]
            .into_iter()
            .find_map(trimmed_non_empty_str)
        })
}

fn extract_raw_input(update: &serde_json::Value) -> Option<serde_json::Value> {
    update.get("rawInput").filter(|v| !v.is_null()).cloned()
}

fn parse_u64_field(value: Option<&serde_json::Value>) -> Option<u64> {
    let v = value?;
    v.as_u64().or_else(|| {
        v.as_f64()
            .filter(|f| f.is_finite() && *f >= 0.0)
            .map(|f| f as u64)
    })
}

fn extract_tool_call_update_output(update: &serde_json::Value) -> String {
    if let Some(s) = update.pointer("/rawOutput/output").and_then(|v| v.as_str()) {
        if !s.is_empty() {
            return s.to_string();
        }
    }
    if let Some(arr) = update.get("content").and_then(|v| v.as_array()) {
        let mut out = String::new();
        for item in arr {
            let text = item
                .pointer("/content/text")
                .and_then(|v| v.as_str())
                .or_else(|| item.get("text").and_then(|v| v.as_str()));
            if let Some(t) = text.filter(|s| !s.is_empty()) {
                if !out.is_empty() && !out.ends_with('\n') && !t.starts_with('\n') {
                    out.push('\n');
                }
                out.push_str(t);
            }
        }
        if !out.is_empty() {
            return out;
        }
    }
    if let Some(v) = update.pointer("/rawOutput/output") {
        if let Some(s) = v.as_str() {
            return s.to_string();
        }
        if !v.is_null() {
            return v.to_string();
        }
    }
    String::new()
}

/// Parses ACP `plan` update entries, preserving the distinction between a valid empty plan
/// (`entries: []` -> `Some(vec![])`) and missing, non-array, or wholly unparseable `entries` (`None`).
pub(super) fn parse_plan_entries(update: &serde_json::Value) -> Option<Vec<AcpPlanEntry>> {
    let arr = update.get("entries")?.as_array()?;
    if arr.is_empty() {
        return Some(Vec::new());
    }
    let parsed: Vec<AcpPlanEntry> = arr
        .iter()
        .filter_map(|item| {
            let content = item
                .get("content")
                .or_else(|| item.get("title"))
                .or_else(|| item.get("subject"))
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())?
                .to_string();
            let status = item
                .get("status")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("pending")
                .to_string();
            let priority = non_empty_str(item.get("priority"));
            Some(AcpPlanEntry {
                content,
                status,
                priority,
            })
        })
        .collect();
    if parsed.is_empty() {
        None
    } else {
        Some(parsed)
    }
}

fn extract_chunk_text(update: &serde_json::Value) -> String {
    update
        .pointer("/content/text")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string()
}

pub(super) fn translate_session_update(n: &JsonRpcNotification) -> Option<(String, DriverEvent)> {
    if n.method != "session/update" {
        tracing::debug!("ignoring unmapped notification: {}", n.method);
        return None;
    }
    let params = n.params.as_ref()?;
    let session_id = params
        .get("sessionId")
        .and_then(|v| v.as_str())?
        .to_string();
    let update = params.get("update")?;
    let kind = update.get("sessionUpdate").and_then(|v| v.as_str())?;

    let event = match kind {
        "user_message_chunk" => DriverEvent::UserMessageChunk {
            session_id: session_id.clone(),
            text: extract_chunk_text(update),
        },
        "agent_message_chunk" => DriverEvent::StreamChunk {
            session_id: session_id.clone(),
            text: extract_chunk_text(update),
        },
        "agent_thought_chunk" => DriverEvent::ThoughtChunk {
            session_id: session_id.clone(),
            text: extract_chunk_text(update),
        },
        "tool_call" => DriverEvent::ToolCall {
            session_id: session_id.clone(),
            tool_call_id: str_field(update, "toolCallId"),
            name: str_field(update, "name"),
            title: str_field(update, "title"),
            args: update
                .get("args")
                .or_else(|| update.get("rawInput"))
                .cloned()
                .unwrap_or(serde_json::Value::Null),
            status: str_field(update, "status"),
            kind: non_empty_str(update.get("kind")).or_else(|| non_empty_str(params.get("kind"))),
            claude_tool_name: extract_claude_tool_name(params, update),
            raw_input: extract_raw_input(update),
            parent_tool_use_id: extract_parent_tool_use_id(params, update),
        },
        "tool_call_update" => DriverEvent::ToolCallUpdate {
            session_id: session_id.clone(),
            tool_call_id: str_field(update, "toolCallId"),
            name: str_field(update, "name"),
            title: update
                .get("title")
                .and_then(|v| v.as_str())
                .map(str::to_string),
            status: str_field(update, "status"),
            output: extract_tool_call_update_output(update),
            kind: non_empty_str(update.get("kind")).or_else(|| non_empty_str(params.get("kind"))),
            claude_tool_name: extract_claude_tool_name(params, update),
            raw_input: extract_raw_input(update),
            parent_tool_use_id: extract_parent_tool_use_id(params, update),
        },
        "plan" => DriverEvent::PlanUpdate {
            session_id: session_id.clone(),
            entries: parse_plan_entries(update)?,
        },
        "session_info_update" => DriverEvent::SessionInfoUpdate {
            session_id: session_id.clone(),
            title: non_empty_str(update.get("title"))?,
        },
        "current_mode_update" => DriverEvent::CurrentModeUpdate {
            session_id: session_id.clone(),
            current_mode_id: [
                update.get("currentModeId"),
                update.get("modeId"),
                update.get("current_mode_id"),
                update.get("mode_id"),
            ]
            .into_iter()
            .find_map(trimmed_non_empty_str)?,
        },
        "current_model_update" => DriverEvent::CurrentModelUpdate {
            session_id: session_id.clone(),
            model_id: [
                update.get("currentModelId"),
                update.get("modelId"),
                update.get("current_model_id"),
                update.get("model_id"),
            ]
            .into_iter()
            .find_map(trimmed_non_empty_str)?,
        },
        "config_option_update" | "config_options_update" => DriverEvent::ConfigOptionUpdate {
            session_id: session_id.clone(),
            config_options: parse_json_vec(
                update
                    .get("configOptions")
                    .or_else(|| update.get("config_options")),
            ),
        },
        "available_commands_update" => DriverEvent::AvailableCommandsUpdate {
            session_id: session_id.clone(),
            commands: parse_available_commands(
                update
                    .get("availableCommands")
                    .or_else(|| update.get("available_commands")),
            ),
        },
        "usage_update" => DriverEvent::UsageUpdate {
            session_id: session_id.clone(),
            used: parse_u64_field(
                update
                    .get("used")
                    .or_else(|| update.get("usedTokens"))
                    .or_else(|| update.get("used_tokens")),
            )
            .unwrap_or(0),
            size: parse_u64_field(
                update
                    .get("size")
                    .or_else(|| update.get("contextWindow"))
                    .or_else(|| update.get("context_window")),
            )
            .unwrap_or(0),
            parent_tool_use_id: extract_parent_tool_use_id(params, update),
        },
        other => {
            tracing::debug!("ignoring unknown session/update variant: {other}");
            return None;
        }
    };

    Some((session_id, event))
}

pub(super) fn parse_permission_request(req: &JsonRpcRequest) -> Option<(String, DriverEvent)> {
    if req.method != "session/request_permission" {
        return None;
    }
    let params = req.params.as_ref()?;
    let session_id = params
        .get("sessionId")
        .and_then(|v| v.as_str())?
        .to_string();
    let tool_call = params.get("toolCall");
    let tool_call_id = tool_call
        .map(|tc| str_field(tc, "toolCallId"))
        .unwrap_or_default();
    let tool_name = tool_call
        .map(|tc| str_field(tc, "name"))
        .unwrap_or_default();
    let title = tool_call
        .map(|tc| str_field(tc, "title"))
        .unwrap_or_default();
    let args = tool_call
        .and_then(|tc| tc.get("args").or_else(|| tc.get("rawInput")))
        .cloned()
        .unwrap_or(serde_json::Value::Null);
    let kind = tool_call
        .and_then(|tc| non_empty_str(tc.get("kind")))
        .or_else(|| non_empty_str(params.get("kind")));
    let claude_tool_name =
        extract_claude_tool_name(params, tool_call.unwrap_or(&serde_json::Value::Null));
    let options: Vec<AcpPermissionOption> = parse_json_vec::<AcpPermissionOption>(params.get("options"))
        .into_iter()
        .filter(|opt| !opt.option_id.trim().is_empty())
        .collect();

    Some((
        session_id.clone(),
        DriverEvent::PermissionRequested {
            request_id: req.id.clone(),
            session_id,
            tool_call_id,
            tool_name,
            title,
            args,
            kind,
            claude_tool_name,
            options,
        },
    ))
}
