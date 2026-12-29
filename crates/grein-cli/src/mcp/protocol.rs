use serde::Deserialize;
use serde_json::{json, Value};

use crate::engine::GreinEngine;

use super::resources::{
    list_resource_templates_response, list_resources_response, read_resource, BlackboardReader,
    ResourceReadError,
};
use super::tools::{call_tool, list_tools_response, ToolDispatchResult};

pub const MCP_PROTOCOL_VERSION: &str = "2024-11-05";

#[derive(Deserialize)]
struct ToolCallParams {
    name: String,
    #[serde(default)]
    arguments: Value,
}

#[derive(Deserialize)]
struct ResourceReadParams {
    uri: String,
}

pub(crate) fn jsonrpc_error(id: Value, code: i64, message: impl Into<String>) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message.into()
        }
    })
}

fn jsonrpc_result(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result
    })
}

fn initialize_result() -> Value {
    json!({
        "protocolVersion": MCP_PROTOCOL_VERSION,
        "capabilities": {
            "tools": {
                "listChanged": false
            },
            "resources": {
                "subscribe": false,
                "listChanged": false
            }
        },
        "serverInfo": {
            "name": "grein",
            "version": env!("CARGO_PKG_VERSION")
        }
    })
}

pub(crate) async fn handle_mcp_line(
    engine: &dyn GreinEngine,
    blackboard_reader: &BlackboardReader,
    line: &str,
) -> Option<String> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }

    let request: Value = match serde_json::from_str(trimmed) {
        Ok(v) => v,
        Err(err) => {
            return Some(
                jsonrpc_error(Value::Null, -32700, format!("parse error: {err}")).to_string(),
            );
        }
    };

    let Some(obj) = request.as_object() else {
        return Some(
            jsonrpc_error(Value::Null, -32600, "invalid request: expected JSON object").to_string(),
        );
    };

    let id_opt = obj.get("id").cloned();
    let is_notification = id_opt.is_none();
    let id = id_opt.unwrap_or(Value::Null);

    if obj.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        if is_notification {
            return None;
        }
        return Some(
            jsonrpc_error(id, -32600, "invalid request: jsonrpc must be \"2.0\"").to_string(),
        );
    }

    let Some(method) = obj.get("method").and_then(Value::as_str) else {
        if is_notification {
            return None;
        }
        return Some(jsonrpc_error(id, -32600, "invalid request: missing method").to_string());
    };

    let params = obj.get("params").cloned().unwrap_or_else(|| json!({}));

    if is_notification {
        return None;
    }

    let response = match method {
        "initialize" => jsonrpc_result(id, initialize_result()),
        "notifications/initialized" | "notifications/cancelled" | "ping" => {
            jsonrpc_result(id, json!({}))
        }
        "tools/list" => jsonrpc_result(id, list_tools_response()),
        "tools/call" => match serde_json::from_value::<ToolCallParams>(params) {
            Ok(args) => match call_tool(engine, &args.name, args.arguments).await {
                ToolDispatchResult::Handled(result) => jsonrpc_result(id, result),
                ToolDispatchResult::UnknownTool(name) => {
                    jsonrpc_error(id, -32601, format!("unknown or disallowed tool: {name}"))
                }
            },
            Err(err) => jsonrpc_error(id, -32602, format!("invalid tools/call params: {err}")),
        },
        "resources/list" => jsonrpc_result(id, list_resources_response()),
        "resources/templates/list" => jsonrpc_result(id, list_resource_templates_response()),
        "resources/read" => match serde_json::from_value::<ResourceReadParams>(params) {
            Ok(args) => match read_resource(engine, blackboard_reader, &args.uri).await {
                Ok(result) => jsonrpc_result(id, result),
                Err(ResourceReadError::InvalidParams(msg)) => jsonrpc_error(id, -32602, msg),
                Err(ResourceReadError::NotFound(msg)) => jsonrpc_error(id, -32002, msg),
                Err(ResourceReadError::Internal(msg)) => jsonrpc_error(id, -32000, msg),
            },
            Err(err) => jsonrpc_error(id, -32602, format!("invalid resources/read params: {err}")),
        },
        other => jsonrpc_error(id, -32601, format!("method not found: {other}")),
    };

    Some(response.to_string())
}
