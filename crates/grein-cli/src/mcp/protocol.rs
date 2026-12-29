use serde::Deserialize;
use serde_json::{json, Value};

use crate::engine::GreinEngine;

use super::resources::{
    list_resource_templates_response, list_resources_response, read_resource, ResourceReadError,
};
use super::tools::{call_tool, list_tools_response, ToolDispatchResult};
use super::McpDefaultContext;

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

enum ParsedRequest {
    Notification,
    Call {
        id: Value,
        method: String,
        params: Value,
    },
    Error(Value),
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

fn parse_mcp_request(trimmed: &str) -> ParsedRequest {
    let request: Value = match serde_json::from_str(trimmed) {
        Ok(v) => v,
        Err(err) => {
            return ParsedRequest::Error(jsonrpc_error(
                Value::Null,
                -32700,
                format!("parse error: {err}"),
            ));
        }
    };
    let Some(obj) = request.as_object() else {
        return ParsedRequest::Error(jsonrpc_error(
            Value::Null,
            -32600,
            "invalid request: expected JSON object",
        ));
    };

    let id_opt = obj.get("id").cloned();
    let error_id = id_opt.clone().unwrap_or(Value::Null);

    if obj.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return ParsedRequest::Error(jsonrpc_error(
            error_id,
            -32600,
            "invalid request: jsonrpc must be \"2.0\"",
        ));
    }
    let Some(method) = obj.get("method").and_then(Value::as_str) else {
        return ParsedRequest::Error(jsonrpc_error(
            error_id,
            -32600,
            "invalid request: missing method",
        ));
    };
    let Some(id) = id_opt else {
        return ParsedRequest::Notification;
    };
    let params = obj.get("params").cloned().unwrap_or_else(|| json!({}));
    ParsedRequest::Call {
        id,
        method: method.to_string(),
        params,
    }
}

async fn dispatch_mcp_method(
    engine: &dyn GreinEngine,
    default_context: &McpDefaultContext,
    id: Value,
    method: &str,
    params: Value,
) -> Value {
    match method {
        "initialize" => jsonrpc_result(id, initialize_result()),
        "notifications/initialized" | "notifications/cancelled" | "ping" => {
            jsonrpc_result(id, json!({}))
        }
        "tools/list" => jsonrpc_result(id, list_tools_response()),
        "tools/call" => dispatch_tool_call(engine, default_context, id, params).await,
        "resources/list" => jsonrpc_result(id, list_resources_response()),
        "resources/templates/list" => jsonrpc_result(id, list_resource_templates_response()),
        "resources/read" => dispatch_resource_read(engine, default_context, id, params).await,
        other => jsonrpc_error(id, -32601, format!("method not found: {other}")),
    }
}

async fn dispatch_tool_call(
    engine: &dyn GreinEngine,
    default_context: &McpDefaultContext,
    id: Value,
    params: Value,
) -> Value {
    let args = match serde_json::from_value::<ToolCallParams>(params) {
        Ok(parsed) => parsed,
        Err(err) => {
            return jsonrpc_error(id, -32602, format!("invalid tools/call params: {err}"));
        }
    };
    match call_tool(engine, default_context, &args.name, args.arguments).await {
        ToolDispatchResult::Handled(result) => jsonrpc_result(id, result),
        ToolDispatchResult::UnknownTool(name) => {
            jsonrpc_error(id, -32601, format!("unknown or disallowed tool: {name}"))
        }
    }
}

async fn dispatch_resource_read(
    engine: &dyn GreinEngine,
    default_context: &McpDefaultContext,
    id: Value,
    params: Value,
) -> Value {
    let args = match serde_json::from_value::<ResourceReadParams>(params) {
        Ok(parsed) => parsed,
        Err(err) => {
            return jsonrpc_error(id, -32602, format!("invalid resources/read params: {err}"));
        }
    };
    match read_resource(engine, default_context, &args.uri).await {
        Ok(result) => jsonrpc_result(id, result),
        Err(ResourceReadError::InvalidParams(msg)) => jsonrpc_error(id, -32602, msg),
        Err(ResourceReadError::NotFound(msg)) => jsonrpc_error(id, -32002, msg),
        Err(ResourceReadError::Internal(msg)) => jsonrpc_error(id, -32000, msg),
    }
}

pub(crate) async fn handle_mcp_line(
    engine: &dyn GreinEngine,
    default_context: &McpDefaultContext,
    line: &str,
) -> Option<String> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    match parse_mcp_request(trimmed) {
        ParsedRequest::Notification => None,
        ParsedRequest::Error(err) => Some(err.to_string()),
        ParsedRequest::Call { id, method, params } => Some(
            dispatch_mcp_method(engine, default_context, id, &method, params)
                .await
                .to_string(),
        ),
    }
}
