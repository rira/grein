use serde::{Deserialize, Serialize};

pub use crate::driver::{
    AcpImageAttachment, AcpSessionOptions, AcpSpawnConfig, AgentDriver, AgentDriverError,
    AgentDriverFactory,
};
pub use crate::protocol::{
    AcpConfigChoice, AcpConfigOption, AcpInitializeResult, AcpMcpCapabilities, AcpModeOption,
    AcpModelOption, AcpPermissionOption, AcpPlanEntry, AcpSessionCapabilities, AcpSessionInfo,
    AcpSessionSummary, AcpSlashCommand, AcpUsage, DriverEvent,
};

pub(super) use crate::framing::JSONRPC_VERSION;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JsonRpcRequest {
    pub jsonrpc: String,
    pub id: serde_json::Value,
    pub method: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub params: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JsonRpcNotification {
    pub jsonrpc: String,
    pub method: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub params: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JsonRpcResponse {
    pub jsonrpc: String,
    pub id: serde_json::Value,
    pub result: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JsonRpcError {
    pub jsonrpc: String,
    #[serde(default)]
    pub id: Option<serde_json::Value>,
    pub error: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum JsonRpcMessage {
    Request(JsonRpcRequest),
    Notification(JsonRpcNotification),
    Response(JsonRpcResponse),
    Error(JsonRpcError),
}

impl<'de> serde::Deserialize<'de> for JsonRpcMessage {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = serde_json::Value::deserialize(deserializer)?;
        let obj = value
            .as_object()
            .ok_or_else(|| serde::de::Error::custom("expected JSON-RPC object"))?;

        if obj.contains_key("method") {
            if let Some(id) = obj.get("id") {
                if id.is_null() {
                    return Err(serde::de::Error::custom(
                        "JSON-RPC request 'id' must not be null",
                    ));
                }
                let req: JsonRpcRequest =
                    serde_json::from_value(value).map_err(serde::de::Error::custom)?;
                return Ok(Self::Request(req));
            }
            let notif: JsonRpcNotification =
                serde_json::from_value(value).map_err(serde::de::Error::custom)?;
            return Ok(Self::Notification(notif));
        }

        let has_non_null_error = obj.get("error").is_some_and(|v| !v.is_null());
        let has_non_null_result = obj.get("result").is_some_and(|v| !v.is_null());
        if has_non_null_error && has_non_null_result {
            return Err(serde::de::Error::custom(
                "JSON-RPC message cannot contain both non-null 'result' and 'error'",
            ));
        }

        if has_non_null_error {
            let err: JsonRpcError =
                serde_json::from_value(value).map_err(serde::de::Error::custom)?;
            return Ok(Self::Error(err));
        }

        if obj.contains_key("result") {
            let resp: JsonRpcResponse =
                serde_json::from_value(value).map_err(serde::de::Error::custom)?;
            return Ok(Self::Response(resp));
        }

        if obj.contains_key("error") {
            return Err(serde::de::Error::custom(
                "JSON-RPC error envelope cannot have null 'error' without 'result'",
            ));
        }

        Err(serde::de::Error::custom(
            "JSON-RPC message must contain 'method', 'result', or 'error'",
        ))
    }
}

impl JsonRpcMessage {
    /// Returns true when the envelope declares JSON-RPC version "2.0".
    pub fn has_valid_version(&self) -> bool {
        let version = match self {
            Self::Request(m) => &m.jsonrpc,
            Self::Notification(m) => &m.jsonrpc,
            Self::Response(m) => &m.jsonrpc,
            Self::Error(m) => &m.jsonrpc,
        };
        version == JSONRPC_VERSION
    }
}

#[derive(Debug, thiserror::Error)]
pub enum StdioRunnerError {
    #[error("Failed to spawn subprocess: {0}")]
    SpawnFailed(#[from] std::io::Error),
    #[error("Subprocess terminated unexpectedly: {0}")]
    ProcessTerminated(String),
    #[error("Process termination timed out")]
    Timeout,
    #[error("Communication error: {0}")]
    CommunicationError(String),
}
