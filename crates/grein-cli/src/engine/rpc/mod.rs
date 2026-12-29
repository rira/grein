mod agent;
mod pty_worktree;
mod races;
mod review;
mod snapshots;
mod spans;
#[cfg(test)]
mod tests;
mod threads;

use std::sync::OnceLock;

use serde::{de::DeserializeOwned, Serialize};
use serde_json::{json, Value};

use super::ports::{GreinEngine, UtcClockPort};
use super::types::{ChronoUtcClock, EngineError};

static PROCESS_STARTED_AT: OnceLock<String> = OnceLock::new();

fn process_started_at() -> &'static str {
    PROCESS_STARTED_AT.get_or_init(|| ChronoUtcClock.now_rfc3339())
}

pub(super) fn to_json<T: Serialize>(value: &T) -> Result<Value, EngineError> {
    serde_json::to_value(value).map_err(|e| EngineError::Protocol(e.to_string()))
}

pub(super) fn rpc_error(id: Value, code: i64, message: String) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

pub(super) fn parse_params<T: DeserializeOwned>(params: &Value) -> Result<T, EngineError> {
    serde_json::from_value(params.clone()).map_err(|e| EngineError::InvalidParams(e.to_string()))
}

async fn route(
    engine: &dyn GreinEngine,
    method: &str,
    params: &Value,
) -> Result<Option<Value>, EngineError> {
    if let Some(result) = threads::route(engine, method, params).await? {
        return Ok(Some(result));
    }
    if let Some(result) = agent::route(engine, method, params).await? {
        return Ok(Some(result));
    }
    if let Some(result) = pty_worktree::route(engine, method, params).await? {
        return Ok(Some(result));
    }
    if let Some(result) = spans::route(engine, method, params).await? {
        return Ok(Some(result));
    }
    if let Some(result) = races::route(engine, method, params).await? {
        return Ok(Some(result));
    }
    if let Some(result) = snapshots::route(engine, method, params).await? {
        return Ok(Some(result));
    }
    if let Some(result) = review::route(engine, method, params).await? {
        return Ok(Some(result));
    }
    if method == "session.ping" {
        engine.ping().await?;
        return Ok(Some(json!({
            "pong": true,
            "version": env!("CARGO_PKG_VERSION"),
            "protocol_version": 1u32,
            "pid": std::process::id(),
            "started_at": process_started_at(),
        })));
    }
    Ok(None)
}

/// Handles one JSON-RPC 2.0 request line and returns the serialized response.
pub async fn dispatch_json_rpc(engine: &dyn GreinEngine, line: &str) -> String {
    let request: Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(e) => return rpc_error(Value::Null, -32700, format!("parse error: {e}")).to_string(),
    };
    let id = request.get("id").cloned().unwrap_or(Value::Null);
    let Some(method) = request.get("method").and_then(Value::as_str) else {
        return rpc_error(id, -32600, "invalid request: missing method".to_string()).to_string();
    };
    let params = request.get("params").cloned().unwrap_or_else(|| json!({}));
    let response = match route(engine, method, &params).await {
        Ok(Some(result)) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
        Ok(None) => rpc_error(id, -32601, format!("method not found: {method}")),
        Err(e) => rpc_error(id, e.rpc_code(), e.to_string()),
    };
    response.to_string()
}
