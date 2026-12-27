use super::protocol::{
    AcpConfigOption, AcpInitializeResult, AcpMcpCapabilities, AcpPermissionOption, AcpPlanEntry,
    AcpSessionCapabilities, AcpSessionInfo, AcpSessionSummary, AcpSlashCommand, DriverEvent,
    JsonRpcError, JsonRpcMessage, JsonRpcNotification, JsonRpcRequest, StdioRunnerError,
    JSONRPC_VERSION,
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

const OUTPUT_WRAPPER_KEYS: &[&str] = &["output", "result", "content", "text", "error", "message"];
const MAX_OUTPUT_EXTRACT_DEPTH: usize = 8;

fn join_non_empty_lines(parts: impl Iterator<Item = String>) -> String {
    let mut out = String::new();
    for part in parts {
        if part.is_empty() {
            continue;
        }
        if !out.is_empty() && !out.ends_with('\n') && !part.starts_with('\n') {
            out.push('\n');
        }
        out.push_str(&part);
    }
    out
}

fn extract_output_value(value: &serde_json::Value, depth: usize) -> String {
    if depth >= MAX_OUTPUT_EXTRACT_DEPTH {
        return match value {
            serde_json::Value::Null => String::new(),
            serde_json::Value::String(s) => s.clone(),
            other => other.to_string(),
        };
    }
    match value {
        serde_json::Value::Null => String::new(),
        serde_json::Value::Bool(b) => b.to_string(),
        serde_json::Value::Number(n) => n.to_string(),
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Array(arr) => {
            join_non_empty_lines(arr.iter().map(|item| extract_output_value(item, depth + 1)))
        }
        serde_json::Value::Object(map) => {
            if map.is_empty() {
                return String::new();
            }
            for key in OUTPUT_WRAPPER_KEYS {
                if let Some(inner) = map.get(*key) {
                    let extracted = extract_output_value(inner, depth + 1);
                    if !extracted.is_empty() {
                        return extracted;
                    }
                }
            }
            if OUTPUT_WRAPPER_KEYS.iter().any(|k| map.contains_key(*k)) {
                return String::new();
            }
            value.to_string()
        }
    }
}

fn extract_tool_call_update_output(update: &serde_json::Value) -> String {
    for key in [
        "rawOutput",
        "raw_output",
        "content",
        "result",
        "output",
        "text",
        "error",
    ] {
        if let Some(val) = update.get(key) {
            let extracted = extract_output_value(val, 0);
            if !extracted.is_empty() {
                return extracted;
            }
        }
    }
    String::new()
}

fn extract_session_id(params: &serde_json::Value) -> Option<String> {
    [params.get("sessionId"), params.get("session_id")]
        .into_iter()
        .find_map(trimmed_non_empty_str)
}

pub(super) fn extract_parent_session_id(req: &JsonRpcRequest) -> Option<String> {
    let params = req.params.as_ref()?;
    [
        params.get("parentSessionId"),
        params.get("parent_session_id"),
        params.pointer("/_meta/claudeCode/parentSessionId"),
        params.pointer("/_meta/claudeCode/parent_session_id"),
    ]
    .into_iter()
    .find_map(trimmed_non_empty_str)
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
    let session_id = extract_session_id(params)?;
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
            parent_tool_use_id: extract_parent_tool_use_id(params, update),
        },
        "agent_thought_chunk" => DriverEvent::ThoughtChunk {
            session_id: session_id.clone(),
            text: extract_chunk_text(update),
            parent_tool_use_id: extract_parent_tool_use_id(params, update),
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
    let session_id = extract_session_id(params)?;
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
    let options: Vec<AcpPermissionOption> =
        parse_json_vec::<AcpPermissionOption>(params.get("options"))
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

fn scan_top_level_json_fields(head: &str) -> (bool, Option<serde_json::Value>) {
    let trimmed = head.trim_start();
    if !trimmed.starts_with('{') {
        return (false, None);
    }
    let bytes = trimmed.as_bytes();
    let mut i = 1;
    let mut depth = 1usize;
    let mut found_id = None;

    while i < bytes.len() && depth >= 1 {
        match bytes[i] {
            b'{' | b'[' => {
                depth += 1;
                i += 1;
            }
            b'}' | b']' => {
                depth = depth.saturating_sub(1);
                i += 1;
            }
            b'"' => {
                let start = i;
                let mut j = i + 1;
                let mut esc = false;
                while j < bytes.len() {
                    if esc {
                        esc = false;
                    } else if bytes[j] == b'\\' {
                        esc = true;
                    } else if bytes[j] == b'"' {
                        j += 1;
                        break;
                    }
                    j += 1;
                }
                if depth == 1 && j <= bytes.len() && bytes.get(j - 1) == Some(&b'"') {
                    if let Ok(key) = serde_json::from_str::<String>(&trimmed[start..j]) {
                        let mut k = j;
                        while k < bytes.len() && bytes[k].is_ascii_whitespace() {
                            k += 1;
                        }
                        if bytes.get(k) == Some(&b':') {
                            k += 1;
                            while k < bytes.len() && bytes[k].is_ascii_whitespace() {
                                k += 1;
                            }
                            if key == "method" {
                                return (true, found_id);
                            }
                            if key == "id" && found_id.is_none() {
                                if let Some(Ok(val)) =
                                    serde_json::Deserializer::from_str(&trimmed[k..])
                                        .into_iter::<serde_json::Value>()
                                        .next()
                                {
                                    found_id = Some(val);
                                }
                            }
                        }
                    }
                }
                i = j;
            }
            _ => i += 1,
        }
    }
    (false, found_id)
}

fn scan_tail_id(tail: &str) -> Option<serde_json::Value> {
    let idx = tail.rfind("\"id\"")?;
    let after_key = tail[idx + 4..].trim_start();
    let after_colon = after_key.strip_prefix(':')?.trim_start();
    serde_json::Deserializer::from_str(after_colon)
        .into_iter::<serde_json::Value>()
        .next()
        .transpose()
        .ok()
        .flatten()
}

pub(crate) fn extract_oversized_response_id(
    head: &str,
    tail: &str,
) -> Option<Option<serde_json::Value>> {
    let (has_method, head_id) = scan_top_level_json_fields(head);
    if has_method {
        return None;
    }
    Some(head_id.or_else(|| scan_tail_id(tail)))
}

pub(super) fn oversized_frame_to_error(
    head: &str,
    tail: &str,
    max_bytes: usize,
) -> Option<JsonRpcMessage> {
    let id = extract_oversized_response_id(head, tail)?
        .unwrap_or_else(|| serde_json::Value::String("__oversized_frame__".to_string()));
    Some(JsonRpcMessage::Error(JsonRpcError {
        jsonrpc: JSONRPC_VERSION.to_string(),
        id: Some(id),
        error: serde_json::json!({
            "code": -32000,
            "message": format!("oversized JSON-RPC response exceeded {max_bytes} bytes"),
        }),
    }))
}

pub(super) fn undecodable_response_to_error(raw: &str, decode_err: &str) -> Option<JsonRpcMessage> {
    let value = serde_json::from_str::<serde_json::Value>(raw).ok()?;
    let obj = value.as_object()?;
    if obj.contains_key("method") {
        return None;
    }
    let id = obj.get("id").filter(|v| !v.is_null())?;
    if !obj.contains_key("result") && !obj.contains_key("error") {
        return None;
    }
    Some(JsonRpcMessage::Error(JsonRpcError {
        jsonrpc: JSONRPC_VERSION.to_string(),
        id: Some(id.clone()),
        error: serde_json::json!({
            "code": -32700,
            "message": format!("undecodable JSON-RPC response frame: {decode_err}"),
        }),
    }))
}

pub(super) fn invalid_version_response_to_error(msg: &JsonRpcMessage) -> Option<JsonRpcMessage> {
    let id = match msg {
        JsonRpcMessage::Response(resp) if !resp.id.is_null() => resp.id.clone(),
        JsonRpcMessage::Error(err) => err.id.as_ref().filter(|v| !v.is_null())?.clone(),
        _ => return None,
    };
    Some(JsonRpcMessage::Error(JsonRpcError {
        jsonrpc: JSONRPC_VERSION.to_string(),
        id: Some(id),
        error: serde_json::json!({
            "code": -32600,
            "message": "unsupported JSON-RPC version in response frame",
        }),
    }))
}
